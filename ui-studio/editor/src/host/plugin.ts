import path from 'node:path'
import { rm } from 'node:fs/promises'
import { randomUUID } from 'node:crypto'

import type { GodotLayoutPatchV1, GodotScreenDesignV1, PreviewContextCatalogV1, RpcResult, RuntimeCaptureStatus, ViewportSpec } from '../shared/types.js'
import { PLUGIN_VERSION, RPC_CHANNEL } from '../shared/types.js'
import { MAX_VIEWPORT, MIN_VIEWPORT } from '../shared/operations.js'
import { createPatch } from '../shared/operations.js'
import { saveDraft } from './drafts.js'
import { asPluginError, PluginError } from './errors.js'
import { exportDesign } from './exporter.js'
import { discoverGodot, type GodotBinary } from './godot-binary.js'
import { discoverProjects, listScenes, resolveProject, resolveScene } from './projects.js'
import { applyContextSelection, assertContextFingerprint, contextCatalog, saveContextPreference } from './preview-context.js'
import { RenderService } from './render-service.js'
import { captureRuntime } from './runtime-capture.js'
import { listVisualAssets, resolveVisualAsset, visualAssetDataUrl } from './asset-catalog.js'
import { copyLayout, createLayout, layoutHead, listLayouts, openLayout, saveLayout, sceneLayoutId } from './layout-store.js'
import { createBlankScreenDesign, createScreenDesignDraft, exportScreenDesign, lintSavedDesign, prepareScreenDesign, saveScreenDesign, suggestDesignPages, verifyScreenDesign } from './screen-designs.js'

export const name = 'ui-studio'
export const inject = ['connection', 'agents', 'workspaceRegistry']

export interface Config {
  /** Absolute Godot executable path. Falls back to GODOT_BIN, PATH, then common platform locations. */
  godotPath?: string
  /** Maximum time for a worker render command. */
  renderTimeoutMs?: number
  /** Test/development override for the packaged GDScript worker. */
  workerPath?: string
}

interface HostContext {
  /** Optional native host lease, released after asynchronous capture cleanup settles. */
  activity?: { begin(): () => void }
  connection: {
    rpc: {
      handle(
        channel: string,
        handler: (endpoint: string, payload: unknown, signal: AbortSignal) => Promise<RpcResult<unknown>>,
        options: { authority: 'trusted-host' | 'loopback' },
      ): void | (() => void | Promise<void>)
    }
  }
  agents: {
    get(sessionId: string): { session: { header: { cwd?: string } } } | undefined
  }
  workspaceRegistry?: {
    get(workspaceId: string): { path: string } | undefined
  }
}

export interface ProcessExitTarget {
  once(event: 'exit', listener: () => void): unknown
  removeListener(event: 'exit', listener: () => void): unknown
}

export interface ProcessSignalTarget {
  readonly pid: number
  prependListener(event: NodeJS.Signals, listener: () => void): unknown
  removeListener(event: NodeJS.Signals, listener: () => void): unknown
  listenerCount(event: NodeJS.Signals): number
  kill(pid: number, signal: NodeJS.Signals): boolean
}

export function registerHostExitCleanup(cleanup: () => void, target: ProcessExitTarget = process): () => void {
  // An exception thrown from an `exit` listener becomes an uncaught exception
  // and changes the process's exit code.
  const guarded = () => { try { cleanup() } catch { /* nothing useful to do while exiting */ } }
  target.once('exit', guarded)
  return () => { target.removeListener('exit', guarded) }
}

export function registerHostSignalCleanup(cleanup: () => void, target: ProcessSignalTarget = process): () => void {
  const entries = (['SIGINT', 'SIGTERM'] as const).map((signal) => {
    const listener = () => {
      // A throwing cleanup must not cost us the listener removal or the signal
      // re-delivery below: without those the process keeps Node's default
      // termination suppressed and never shuts down.
      try { cleanup() } catch { /* nothing useful to do while terminating */ }
      target.removeListener(signal, listener)
      // Installing a signal listener suppresses Node's default termination.
      // If DSH has no handler of its own, restore the default behavior by
      // re-delivering the signal after our listener has removed itself.
      if (target.listenerCount(signal) === 0) target.kill(target.pid, signal)
    }
    // Run before the CLI handler, which may call process.exit synchronously.
    target.prependListener(signal, listener)
    return { signal, listener }
  })
  return () => {
    for (const { signal, listener } of entries) target.removeListener(signal, listener)
  }
}

function record(value: unknown): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) throw new PluginError('BAD_REQUEST', 'RPC payload must be an object.')
  return value as Record<string, unknown>
}

function viewport(value: unknown): ViewportSpec {
  if (value === undefined) return { width: 1152, height: 648 }
  const input = record(value)
  const width = Number(input.width)
  const height = Number(input.height)
  if (!Number.isInteger(width) || !Number.isInteger(height) || width < MIN_VIEWPORT || height < MIN_VIEWPORT || width > MAX_VIEWPORT || height > MAX_VIEWPORT) {
    throw new PluginError('INVALID_VIEWPORT', `Viewport width and height must be integers from ${MIN_VIEWPORT} to ${MAX_VIEWPORT}.`)
  }
  return { width, height }
}

function errorResult(error: unknown): RpcResult<never> {
  const value = asPluginError(error)
  if (value.code === 'REQUEST_CANCELLED') {
    return { ok: false, error: { code: 'cancelled', message: value.message, details: { issues: [], pluginCode: value.code } } }
  }
  if (value.code === 'INTERNAL_ERROR') {
    return { ok: false, error: { code: 'internal', message: value.message, details: { issues: [], pluginCode: value.code } } }
  }
  return {
    ok: false,
    error: {
      // DSH's wire protocol intentionally has a closed error-code union, so
      // the plugin-level code travels in details for the client to act on
      // (e.g. offering a reload when the source changed under a draft).
      code: 'bad-request',
      message: value.message,
      details: { issues: value.issues, pluginCode: value.code, ...value.details },
    },
  }
}

export function apply(ctx: HostContext, config: Config = {}): void | (() => Promise<void>) {
  let binaryPromise: Promise<GodotBinary> | undefined
  let renderService: RenderService | undefined
  let renderServicePromise: Promise<RenderService> | undefined
  let disposed = false
  type CaptureJob = { projectRoot: string; controller: AbortController; status: RuntimeCaptureStatus; task: Promise<void>; expiry?: ReturnType<typeof setTimeout> }
  const captures = new Map<string, CaptureJob>()

  // DSH's CLI can terminate the Node process before the async Cordis disposer
  // is awaited. Signal handlers run before the CLI's own shutdown handler, and
  // the exit hook covers explicit process.exit / normal event-loop shutdown.
  // Both paths are idempotent and synchronously terminate detached workers.
  const disposeWorkersImmediately = () => { disposed = true; for (const capture of captures.values()) capture.controller.abort(); renderService?.disposeImmediately() }
  const removeExitCleanup = registerHostExitCleanup(disposeWorkersImmediately)
  const removeSignalCleanup = registerHostSignalCleanup(disposeWorkersImmediately)

  const getBinary = () => binaryPromise ??= discoverGodot(config.godotPath)
  const getRenderService = () => renderServicePromise ??= (async () => {
    const binary = await getBinary()
    if (disposed) throw new PluginError('REQUEST_CANCELLED', 'UI Studio was closed while Godot was starting.')
    return renderService = new RenderService(binary, config.renderTimeoutMs ?? 30_000, config.workerPath)
  })()

  const disposeRpc = ctx.connection.rpc.handle(RPC_CHANNEL, async (endpoint, payloadValue, signal) => {
    try {
      const payload = record(payloadValue)
      const workspaceId = payload.workspaceId
      let cwd: string | undefined
      if (typeof workspaceId === 'string' && workspaceId) {
        const workspace = ctx.workspaceRegistry?.get(workspaceId)
        if (!workspace) throw new PluginError('WORKSPACE_NOT_FOUND', 'The selected DSH workspace is no longer available.')
        cwd = workspace.path
      } else {
        const sessionId = payload.sessionId
        if (typeof sessionId !== 'string' || !sessionId) throw new PluginError('PROJECT_SCOPE_REQUIRED', 'workspaceId or sessionId is required.')
        const agent = ctx.agents.get(sessionId)
        if (!agent) throw new PluginError('SESSION_NOT_FOUND', 'The selected DSH session is not live.')
        cwd = agent.session.header.cwd
        if (!cwd) throw new PluginError('SESSION_CWD_MISSING', 'The selected DSH session has no workspace directory.')
      }
      if (signal.aborted) throw new PluginError('REQUEST_CANCELLED', 'The request was cancelled.')

      if (endpoint === 'status') {
        try {
          const binary = await getBinary()
          return { ok: true, value: { pluginVersion: PLUGIN_VERSION, available: true, godot: binary } }
        } catch (error) {
          const problem = asPluginError(error)
          return { ok: true, value: { pluginVersion: PLUGIN_VERSION, available: false, error: { code: problem.code, message: problem.message, issues: problem.issues } } }
        }
      }

      if (endpoint === 'project.discover') {
        const projects = await discoverProjects(cwd, 3)
        return { ok: true, value: { projects } }
      }

      const project = await resolveProject(cwd, payload.projectId)
      if (endpoint === 'scene.list') return { ok: true, value: { scenes: await listScenes(project) } }
      if (endpoint === 'layout.list') return { ok: true, value: { layouts: await listLayouts(project) } }
      if (endpoint === 'layout.open') return { ok: true, value: { layout: await openLayout(project, payload.layoutId) } }
      if (endpoint === 'layout.head') return { ok: true, value: { version: await layoutHead(project, payload.layoutId) } }
      if (endpoint === 'layout.copy') return { ok: true, value: { layout: await copyLayout(project, payload.layoutId, payload.name) } }
      if (endpoint === 'layout.copyLocal') {
        const raw = payload.payload as { kind?: unknown; design?: unknown } | undefined
        const id = raw?.kind === 'screen-design' ? `design-${randomUUID()}` : `layout-${randomUUID()}`
        const layoutPayload = raw?.kind === 'screen-design'
          ? { kind: 'screen-design' as const, design: { ...await prepareScreenDesign(project, raw.design), id } }
          : payload.payload as never
        const name = typeof payload.name === 'string' && payload.name.trim() ? payload.name.trim() : 'Layout copy'
        return { ok: true, value: { layout: await createLayout(project, { id, name, payload: layoutPayload }) } }
      }
      if (endpoint === 'layout.save') {
        const raw = payload.payload as { kind?: unknown; design?: unknown } | undefined
        const layoutPayload = raw?.kind === 'screen-design'
          ? { kind: 'screen-design' as const, design: await prepareScreenDesign(project, raw.design) }
          : payload.payload
        return { ok: true, value: { layout: await saveLayout(project, { id: payload.layoutId, name: payload.name, payload: layoutPayload, expectedRevision: payload.expectedRevision, expectedEtag: payload.expectedEtag }) } }
      }
      if (endpoint === 'layout.rebaseScene') {
        const current = await openLayout(project, payload.layoutId)
        if (!current || current.document.payload.kind !== 'scene-patch') throw new PluginError('LAYOUT_NOT_FOUND', 'The shared scene layout no longer exists.')
        const patch = current.document.payload.patch
        const previewContext = await contextCatalog(project, patch.scenePath, true)
        const rendered = await (await getRenderService()).render(project, patch.scenePath, patch.viewport, patch, signal, previewContext)
        const failures = rendered.snapshot.diagnostics.filter(item => item.severity === 'error' || item.code === 'PATCH_NODE_MISSING')
        if (failures.length) throw new PluginError('REBASE_FAILED', 'The source scene changed and some layout operations can no longer be replayed.', failures.map(item => `${item.code}${item.nodePath ? ` (${item.nodePath})` : ''}: ${item.message}`))
        const version = payload.version as { revision?: unknown; etag?: unknown } | undefined
        const rebased = { ...patch, baseFingerprint: rendered.snapshot.fingerprint, updatedAt: new Date().toISOString() }
        const layout = await saveLayout(project, { id: current.document.id, name: current.document.name, payload: { kind: 'scene-patch', scenePath: patch.scenePath, patch: rebased }, expectedRevision: version?.revision, expectedEtag: version?.etag })
        return { ok: true, value: { layout, rendered: { ...rendered, draft: rebased, contextCatalog: previewContext } } }
      }
      if (endpoint === 'layout.captureStatus' || endpoint === 'layout.cancelCapture') {
        const job = typeof payload.captureId === 'string' ? captures.get(payload.captureId) : undefined
        if (!job || job.projectRoot !== project.root) throw new PluginError('CAPTURE_NOT_FOUND', 'This capture job is no longer available. Check saved layouts or start a new capture.')
        if (endpoint === 'layout.cancelCapture' && job.status.state === 'running') {
          job.status = { state: 'cancelling', phase: 'Stopping the game and cleaning temporary files' }
          job.controller.abort()
        }
        return { ok: true, value: job.status }
      }
      if (endpoint === 'layout.importScene' || endpoint === 'layout.startCapture') {
        const importScene = async (captured?: Awaited<ReturnType<typeof captureRuntime>>, operationSignal = signal) => {
          const scene = await resolveScene(project, captured?.scenePath ?? payload.scenePath)
          const listed = (await listScenes(project)).find(candidate => candidate.path === scene.path)
          if (listed?.runtimeBuilt) throw new PluginError('SCENE_RUNTIME_BUILT', 'This scene builds its UI in a script. Choose one of its suggested serialized scenes instead.', listed.suggestedScenes ?? [])
          const id = sceneLayoutId(scene.path)
          let layout = await openLayout(project, id)
          const previewContext = await contextCatalog(project, scene.path, true)
          const renderService = await getRenderService()
          let rendered: Awaited<ReturnType<RenderService['render']>>
          if (!layout || layout.legacy) {
            const base = await renderService.render(project, scene.path, viewport(payload.viewport ?? project.viewport), undefined, operationSignal, previewContext)
            const patch = layout?.document.payload.kind === 'scene-patch'
              ? layout.document.payload.patch
              : createPatch({ projectId: project.id, scenePath: scene.path, viewport: base.snapshot.viewport, fingerprint: base.snapshot.fingerprint })
            operationSignal.throwIfAborted()
            layout = await createLayout(project, { id, name: captured ? `${path.posix.basename(captured.sourceScene, '.tscn')} capture · ${new Date().toLocaleString()}` : listed?.name ?? path.posix.basename(scene.path, '.tscn'), payload: { kind: 'scene-patch', scenePath: scene.path, patch } })
            rendered = patch.operations.length ? await renderService.render(project, scene.path, patch.viewport, patch, operationSignal, previewContext) : base
          } else {
            const patch = layout.document.payload.kind === 'scene-patch' ? layout.document.payload.patch : undefined
            if (!patch) throw new PluginError('LAYOUT_KIND_MISMATCH', 'The selected layout is not a scene layout.')
            rendered = await renderService.render(project, scene.path, patch.viewport, patch, operationSignal, previewContext)
          }
          return { layout, rendered: { ...rendered, draft: layout.document.payload.kind === 'scene-patch' ? layout.document.payload.patch : undefined, contextCatalog: previewContext } }
        }
        if (endpoint === 'layout.importScene') return { ok: true, value: await importScene() }
        if (disposed) throw new PluginError('REQUEST_CANCELLED', 'UI Studio is closed.')
        if (payload.allowScripts !== true) throw new PluginError('CAPTURE_TRUST_REQUIRED', 'Runtime capture runs this game’s scripts. Enable the trust checkbox to continue.')
        if ([...captures.values()].some(job => job.projectRoot === project.root && (job.status.state === 'running' || job.status.state === 'cancelling'))) throw new PluginError('CAPTURE_BUSY', 'This project already has a capture in progress. Wait for it to finish or cancel it.')
        const captureId = randomUUID()
        const job: CaptureJob = { projectRoot: project.root, controller: new AbortController(), status: { state: 'running', phase: 'Preparing capture' }, task: Promise.resolve() }
        const finishActivity = ctx.activity?.begin()
        captures.set(captureId, job)
        job.task = (async () => {
          let captured: Awaited<ReturnType<typeof captureRuntime>> | undefined
          try {
            captured = await captureRuntime(project, await getBinary(), { scenePath: payload.scenePath, allowScripts: payload.allowScripts, delaySeconds: payload.delaySeconds, viewport: viewport(payload.viewport ?? project.viewport) }, job.controller.signal, phase => {
              if (job.status.state === 'running') job.status = { state: 'running', phase }
            })
            job.controller.signal.throwIfAborted()
            job.status = { state: 'running', phase: 'Preparing the editable preview' }
            job.status = { state: 'completed', result: await importScene(captured, job.controller.signal) }
          } catch (error) {
            // A failed preview has no saved layout; don't keep an orphaned capture.
            if (captured) await rm(path.join(project.root, path.dirname(captured.scenePath)), { recursive: true, force: true }).catch(() => undefined)
            job.status = job.controller.signal.aborted ? { state: 'cancelled' } : { state: 'failed', message: asPluginError(error).message }
          } finally {
            finishActivity?.()
            if (!disposed) job.expiry = setTimeout(() => captures.delete(captureId), 5 * 60_000).unref()
          }
        })()
        return { ok: true, value: { captureId } }
      }
      if (endpoint === 'asset.list') {
        return { ok: true, value: await listVisualAssets(project, {
          query: payload.query, category: payload.category, offset: payload.offset, limit: payload.limit, force: payload.force === true,
        }) }
      }
      if (endpoint === 'asset.thumbnail') {
        const asset = await resolveVisualAsset(project, payload.assetId)
        // Catalog previews must never occupy the design-preview Godot worker.
        // Scene components use a deterministic, script-free metadata card here;
        // their full static rendering remains available in the scene editor.
        const imageDataUrl = await visualAssetDataUrl(project, asset, payload.full === true ? undefined : 384, signal)
        return { ok: true, value: { assetId: asset.id, imageDataUrl, width: asset.width, height: asset.height } }
      }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: await suggestDesignPages(project) } }
      if (endpoint === 'design.create') {
        const design = await prepareScreenDesign(project, await createScreenDesignDraft(project, payload.suggestionId))
        const layout = await createLayout(project, { id: design.id, name: design.name, payload: { kind: 'screen-design', design } })
        return { ok: true, value: { design: layout.document.payload.kind === 'screen-design' ? layout.document.payload.design : design, lint: await lintSavedDesign(project, design), layout } }
      }
      if (endpoint === 'design.createBlank') {
        const design = await prepareScreenDesign(project, await createBlankScreenDesign(project, { name: payload.name, viewport: payload.viewport, targetScene: payload.targetScene }))
        const layout = await createLayout(project, { id: design.id, name: design.name, payload: { kind: 'screen-design', design } })
        return { ok: true, value: { design, lint: await lintSavedDesign(project, design), layout } }
      }
      if (endpoint === 'design.open') {
        const layout = await openLayout(project, payload.designId)
        return { ok: true, value: { design: layout?.document.payload.kind === 'screen-design' ? layout.document.payload.design : undefined, layout } }
      }
      if (endpoint === 'design.save') {
        if (typeof payload.layoutId === 'string' && payload.version && typeof payload.version === 'object') {
          const version = payload.version as { revision?: unknown; etag?: unknown }
          const design = await prepareScreenDesign(project, payload.design)
          const layout = await saveLayout(project, { id: payload.layoutId, name: design.name, payload: { kind: 'screen-design', design }, expectedRevision: version.revision, expectedEtag: version.etag })
          return { ok: true, value: { design: layout.document.payload.kind === 'screen-design' ? layout.document.payload.design : design, layout } }
        }
        return { ok: true, value: { design: await saveScreenDesign(project, payload.design) } }
      }
      if (endpoint === 'design.preview' || endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint: await lintSavedDesign(project, payload.design) } }
      let exportLayoutId: string | undefined
      if ((endpoint === 'design.export' || endpoint === 'design.verify') && payload.layoutId !== undefined) {
        const layout = await openLayout(project, payload.layoutId)
        const matches = payload.design !== undefined
          ? layout?.document.payload.kind === 'screen-design' && layout.document.payload.design.id === (payload.design as { id?: string })?.id
          : layout?.document.payload.kind === 'scene-patch' && layout.document.payload.scenePath === payload.scenePath
        if (!layout || !matches) throw new PluginError('LAYOUT_NOT_FOUND', 'The selected layout no longer matches this design.')
        exportLayoutId = layout.document.id
      }
      if (endpoint === 'design.export' && payload.design !== undefined) {
        return { ok: true, value: await exportScreenDesign(project, { design: payload.design, layoutId: exportLayoutId, initialImageDataUrl: payload.initialImageDataUrl, targetImageDataUrl: payload.targetImageDataUrl }) }
      }
      if (endpoint === 'design.verify') return { ok: true, value: await verifyScreenDesign(project, payload.design, payload.targetScene, {
        layoutId: exportLayoutId,
        render: async (targetScene: string, design: GodotScreenDesignV1) => {
          const contextElement = design.elements.find((element) => element.contextOnly && element.assetId)
          let context: PreviewContextCatalogV1 | undefined
          if (contextElement?.assetId) {
            const asset = await resolveVisualAsset(project, contextElement.assetId)
            const selected = { id: `verify-${asset.id}`, mode: 'asset' as const, label: asset.label, sourcePath: asset.canonicalPath, reason: 'Locked context from the exported screen-design contract.', confidence: 'high' as const, sha256: asset.sha256, fit: 'cover' as const, locked: true as const }
            context = { candidates: [selected], selected, preference: { mode: 'auto', contextId: selected.id, solidColor: '#132421', updatedAt: new Date().toISOString() } }
          }
          return (await (await getRenderService()).render(project, targetScene, design.viewport, undefined, signal, context)).imageDataUrl
        },
      }) }
      const scene = await resolveScene(project, payload.scenePath)

      if (endpoint === 'context.list') return { ok: true, value: await contextCatalog(project, scene.path, true) }
      if (endpoint === 'context.save') return { ok: true, value: await saveContextPreference(project, scene.path, payload.preference) }
      const previewContext = applyContextSelection(await contextCatalog(project, scene.path, endpoint === 'design.export'), payload.contextId)

      if (endpoint === 'scene.open') {
        const result = await (await getRenderService()).open(project, scene.path, viewport(payload.viewport), signal, payload.acceptSourceChanges === true, previewContext)
        return { ok: true, value: { ...result, contextCatalog: previewContext } }
      }
      if (endpoint === 'scene.preview') {
        const patch = payload.patch as GodotLayoutPatchV1 | undefined
        const result = await (await getRenderService()).render(project, scene.path, viewport(payload.viewport ?? patch?.viewport), patch, signal, previewContext)
        return { ok: true, value: { ...result, contextCatalog: previewContext } }
      }
      if (endpoint === 'draft.save') {
        return { ok: true, value: { draft: await saveDraft(project, scene.path, payload.patch) } }
      }
      if (endpoint === 'design.export') {
        assertContextFingerprint(previewContext, payload.contextSha256)
        const result = await exportDesign({ project, scenePath: scene.path, layoutId: exportLayoutId, patchValue: payload.patch, renderService: await getRenderService(), signal, context: previewContext, reviewOnly: payload.reviewOnly === true })
        return { ok: true, value: result }
      }
      throw new PluginError('ENDPOINT_NOT_FOUND', `Unknown UI Studio endpoint: ${endpoint}`)
    } catch (error) {
      return errorResult(error)
    }
  }, { authority: 'trusted-host' })

  return async () => {
    disposed = true
    for (const capture of captures.values()) capture.controller.abort()
    await Promise.allSettled([...captures.values()].map(job => job.task))
    for (const job of captures.values()) if (job.expiry) clearTimeout(job.expiry)
    captures.clear()
    removeExitCleanup()
    removeSignalCleanup()
    if (typeof disposeRpc === 'function') await disposeRpc()
    await renderServicePromise?.catch(() => undefined)
    await renderService?.dispose()
  }
}
