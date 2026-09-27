import { existsSync, rmSync } from 'node:fs'
import type { ChildProcess } from 'node:child_process'
import { access, mkdir, mkdtemp, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

import type { GodotLayoutPatchV1, PreviewContextCatalogV1, RenderedScene, SceneDiagnostic, SceneNodeSnapshot, SourceFingerprint, ViewportSpec } from '../shared/types.js'
import { createPatch, validatePatch } from '../shared/operations.js'
import { cancelCleanupWatcher, startCleanupWatcher } from './cleanup-watcher.js'
import { loadDraft, saveDraft } from './drafts.js'
import { PluginError } from './errors.js'
import { sceneFingerprint } from './fingerprint.js'
import type { GodotBinary } from './godot-binary.js'
import { createSafeMirror, mirrorCapturedScene } from './mirror.js'
import type { DiscoveredProject } from './projects.js'
import { workerContext } from './preview-context.js'
import { GodotWorkerClient } from './worker-client.js'

/**
 * A scene whose UI is created in `_ready()` serializes as little more than its
 * root, so the script-free preview is legitimately blank. Left unexplained,
 * that reads as a broken renderer, so say plainly that this particular scene
 * has nothing to design.
 */
function runtimeBuiltDiagnostic(
  scenePath: string,
  nodes: SceneNodeSnapshot[],
  mirrorDiagnostics: SceneDiagnostic[],
): SceneDiagnostic | undefined {
  // Any scene in the dependency closure can be the one that builds itself at
  // run time: a wrapper that only instances such a scene renders just as blank
  // and needs the same explanation.
  const scripted = mirrorDiagnostics.filter((item) => item.code === 'PROJECT_SCRIPT_IGNORED' && item.sourcePath)
  if (scripted.length === 0) return undefined
  // A Node2D has no rect, so a rect test alone would condemn perfectly
  // editable marker, particle and effect scenes. Serialized transforms count
  // as layout worth designing.
  const editable = nodes.filter((node) => node.visible
    && ((node.bounds.width > 0 && node.bounds.height > 0) || (node.kind === 'node2d' && node.constraints.editable)))
  if (editable.length > 0) return undefined
  const culprit = scripted.find((item) => item.sourcePath === scenePath)?.sourcePath ?? scripted[0].sourcePath!
  const relation = culprit === scenePath ? 'Its nodes are' : `\`${culprit}\`, which it instances, has its nodes`
  return {
    severity: 'warning',
    code: 'SCENE_BUILT_AT_RUNTIME',
    message: `${scenePath} has no serialized layout to edit. ${relation} created by a script at run time, which the preview deliberately does not execute. Move the layout into the .tscn to design it here.`,
    sourcePath: scenePath,
  }
}

/**
 * Reading the source can fail for reasons the browser cannot act on — a
 * permission bit, a file that vanished mid-session. A raw errno reaching the
 * design tab tells the designer nothing about what to do.
 */
async function readFingerprint(project: DiscoveredProject, scenePath: string): Promise<SourceFingerprint[]> {
  try {
    return await sceneFingerprint(project, scenePath)
  } catch (error) {
    throw new PluginError('SOURCE_UNREADABLE', 'This scene or one of its resources could not be read. Check that the project files are readable.', [String(error)])
  }
}

interface PreparedProject {
  project: DiscoveredProject
  mirrorRoot: string
  diagnostics: RenderedScene['snapshot']['diagnostics']
  worker: GodotWorkerClient
  /** SHA-256 of every text source the mirror captured, hashed before sanitizing. */
  sources: Map<string, string>
  /** Per-scene dependency closure as resolved inside the mirror, cached lazily. */
  closures: Map<string, Set<string>>
}

export class RenderService {
  private readonly projects = new Map<string, PreparedProject>()
  private readonly preparing = new Map<string, Promise<PreparedProject>>()
  private readonly replacing = new Map<string, Promise<PreparedProject>>()
  private readonly freshening = new Map<string, Promise<PreparedProject | undefined>>()
  private disposed = false
  private temporaryRoot?: string
  private creatingRoot?: Promise<string>
  private cleanupWatcher?: ChildProcess

  constructor(private readonly binary: GodotBinary, private readonly timeoutMs: number, private readonly workerPath?: string) {}

  private async root(): Promise<string> {
    if (this.disposed) throw new PluginError('SERVICE_DISPOSED', 'The Godot preview service has shut down. Reopen the design tab.')
    if (this.temporaryRoot) return this.temporaryRoot
    this.creatingRoot ??= mkdtemp(path.join(os.tmpdir(), 'ui-studio-')).then(root => {
      this.temporaryRoot = root
      this.cleanupWatcher = startCleanupWatcher(root)
      return root
    }).finally(() => { this.creatingRoot = undefined })
    return this.creatingRoot
  }

  /**
   * Concurrent callers must share one rebuild. Previews arrive at drag cadence,
   * so without this a single source change starts several mirror builds that
   * overwrite each other's scratch directories and can leave the mirror with
   * no project.godot at all — permanently wedging the session.
   */
  async prepare(project: DiscoveredProject): Promise<PreparedProject> {
    const inFlight = this.preparing.get(project.id)
    if (inFlight) return inFlight
    const started = this.doPrepare(project).finally(() => {
      if (this.preparing.get(project.id) === started) this.preparing.delete(project.id)
    })
    this.preparing.set(project.id, started)
    return started
  }

  /**
   * Removes a mirror abandoned because the service was disposed mid-build,
   * along with the temporary root it re-created — the service has already
   * forgotten that path, so nothing else would ever remove it.
   */
  private async discardMirror(mirrorRoot: string): Promise<void> {
    const root = path.dirname(mirrorRoot)
    // This removes a directory tree recursively, so it verifies the target is
    // one of ours rather than trusting the caller's arithmetic.
    if (!path.basename(root).startsWith('ui-studio-') || path.dirname(root) !== os.tmpdir()) return
    await rm(mirrorRoot, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 }).catch(() => undefined)
    await rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 }).catch(() => undefined)
    // A build abandoned mid-flight can still have directory creations queued
    // in the threadpool, so this removal is best-effort by nature. When it
    // does not stick, the watcher must survive to finish the job — silently
    // dropping the failure is how a recoverable leak became a permanent one.
    if (existsSync(root)) this.cleanupWatcher = undefined
  }

  private async doPrepare(project: DiscoveredProject): Promise<PreparedProject> {
    const previous = this.projects.get(project.id)
    if (previous) await previous.worker.stop()
    const root = await this.root()
    if (this.disposed) throw new PluginError('SERVICE_DISPOSED', 'The Godot preview service shut down while preparing this project. Reopen the design tab.')
    const mirrorRoot = path.join(root, project.id)
    await mkdir(path.dirname(mirrorRoot), { recursive: true })
    let mirror
    try {
      mirror = await createSafeMirror(project, mirrorRoot)
    } catch (error) {
      // Disposal removes the tree out from under the build, so its I/O errors
      // are a shutdown, not a problem with the designer's project.
      if (this.disposed) {
        await this.discardMirror(mirrorRoot)
        throw new PluginError('SERVICE_DISPOSED', 'The Godot preview service shut down while preparing this project. Reopen the design tab.')
      }
      // Permission and I/O failures reaching the browser as a raw Node errno
      // give the designer nothing to act on.
      throw new PluginError('MIRROR_BUILD_FAILED', 'The isolated preview copy of this project could not be built. The details below name the file that failed.', [String(error)])
    }
    // `dispose()` may have run while the mirror was being built: it cleared
    // `projects`, cancelled the cleanup watcher and removed the temporary
    // root, which `createSafeMirror` has just re-created. Registering a worker
    // now would leave a Godot process nothing references — unstoppable, since
    // the host's exit hooks are removed before the disposer is awaited — plus
    // a full project mirror stranded in the temp directory.
    if (this.disposed) {
      await this.discardMirror(mirrorRoot)
      throw new PluginError('SERVICE_DISPOSED', 'The Godot preview service shut down while preparing this project. Reopen the design tab.')
    }
    const worker = new GodotWorkerClient(this.binary, mirrorRoot, this.workerPath)
    const prepared: PreparedProject = {
      project, mirrorRoot, diagnostics: mirror.diagnostics, worker,
      sources: mirror.sources, closures: new Map(),
    }
    this.projects.set(project.id, prepared)
    return prepared
  }

  private async prepared(project: DiscoveredProject): Promise<PreparedProject> {
    return this.projects.get(project.id) ?? this.prepare(project)
  }

  /**
   * The mirror is a point-in-time copy while fingerprints always read the live
   * source. If those two drift apart, a render shows stale pixels while the
   * snapshot claims the current hash — an exported package would then describe
   * content the project does not contain, and the receiving agent's SHA-256
   * re-verification would still pass.
   *
   * The comparison is by content, never by timestamp. A backup restore,
   * `tar -x`, `rsync -a` or `cp -p` rewrites a file with its original mtime,
   * and deleting a dependency changes no surviving file's mtime at all; both
   * are ordinary events that a timestamp check cannot see.
   */
  private async mirrorDiffersFromSource(scenePath: string, fingerprint: SourceFingerprint[], prepared: PreparedProject): Promise<boolean> {
    // Only files whose content the mirror captured can make it stale. Anything
    // else it either skipped deliberately (a symlink, a directory outside the
    // scan) or mapped through to the live file, so there is nothing to drift.
    // A genuinely new dependency still forces a rebuild, because referencing it
    // changed the bytes of the scene that does the referencing.
    const tracked = fingerprint.filter((item) => prepared.sources.has(item.path))
    if (tracked.some((item) => prepared.sources.get(item.path) !== item.sha256)) return true

    // A dependency that disappeared leaves every surviving file byte-identical,
    // so it shows only as a shrunken dependency set. Compare like with like:
    // both sides restricted to the paths the mirror captured.
    let mirrored = prepared.closures.get(scenePath)
    if (!mirrored) {
      const mirrorProject = { ...prepared.project, root: prepared.mirrorRoot }
      try {
        mirrored = new Set((await sceneFingerprint(mirrorProject, scenePath)).map((item) => item.path))
      } catch {
        // An unreadable mirror is by definition not usable; rebuild rather
        // than surface its internal temp paths to the browser.
        return true
      }
      prepared.closures.set(scenePath, mirrored)
    }
    const expected = [...mirrored].filter((item) => prepared.sources.has(item))
    const live = new Set(tracked.map((item) => item.path))
    return expected.length !== live.size || expected.some((item) => !live.has(item))
  }

  /**
   * Returns a mirror that agrees with the source, rebuilding it if it does
   * not. Deciding and rebuilding is one serialized step per project: a burst
   * of previews all measure the *old* mirror otherwise, and each starts its
   * own rebuild as the previous one's in-flight memo clears — stopping a
   * worker the others are still using and multiplying Godot processes.
   */
  private async freshMirror(project: DiscoveredProject, scenePath: string, fingerprint: SourceFingerprint[]): Promise<PreparedProject> {
    const queued = (this.freshening.get(project.id) ?? Promise.resolve()).catch(() => undefined).then(async () => {
      let prepared = this.projects.get(project.id) ?? await this.prepare(project)
      const addCapture = async () => {
        if (!/^\.ui-studio\/captures\/[^/]+\/scene\.tscn$/.test(scenePath)
          || prepared.sources.get(scenePath) === fingerprint.find(item => item.path === scenePath)?.sha256) return
        const captured = await mirrorCapturedScene(project, prepared.mirrorRoot, scenePath)
        prepared.sources.set(scenePath, captured.sha256)
        prepared.closures.delete(scenePath)
        prepared.diagnostics = [...prepared.diagnostics.filter(item => item.sourcePath !== scenePath), ...captured.diagnostics]
      }
      await addCapture()
      const mirroredScene = path.join(prepared.mirrorRoot, ...scenePath.split('/'))
      const stale = await access(mirroredScene).then(() => false, () => true)
        || await this.mirrorDiffersFromSource(scenePath, fingerprint, prepared)
      if (stale) { prepared = await this.prepare(project); await addCapture() }
      return prepared
    })
    this.freshening.set(project.id, queued)
    try {
      return await queued
    } finally {
      if (this.freshening.get(project.id) === queued) this.freshening.delete(project.id)
    }
  }

  /**
   * Replaces a dead worker at most once per project. A rebuild stops the
   * current worker, so every render already in flight fails at the same
   * moment; each used to construct its own replacement and overwrite the
   * others in `projects`, leaving Godot processes nothing could ever stop —
   * they outlived `dispose()` and kept running against a deleted mirror.
   */
  private async replaceWorker(project: DiscoveredProject, failed: PreparedProject): Promise<PreparedProject> {
    const inFlight = this.replacing.get(project.id)
    if (inFlight) return inFlight
    const started = (async () => {
      // A rebuild in flight stopped this worker and is already building its
      // replacement. Launching another here would be orphaned the moment the
      // rebuild installs its own — a Godot process nothing can ever stop.
      const rebuilding = this.preparing.get(project.id)
      if (rebuilding) return rebuilding
      const current = this.projects.get(project.id)
      // Someone already installed a fresh worker (a peer render that lost the
      // same race). Adopt it instead of launching another.
      if (current && current.worker !== failed.worker) return current
      await failed.worker.stop()
      const next: PreparedProject = { ...failed, worker: new GodotWorkerClient(this.binary, failed.mirrorRoot, this.workerPath) }
      this.projects.set(project.id, next)
      return next
    })().finally(() => {
      if (this.replacing.get(project.id) === started) this.replacing.delete(project.id)
    })
    this.replacing.set(project.id, started)
    return started
  }

  async render(project: DiscoveredProject, scenePath: string, viewport: ViewportSpec, patch: GodotLayoutPatchV1 | undefined, signal?: AbortSignal, context?: PreviewContextCatalogV1): Promise<RenderedScene> {
    if (patch) {
      try { validatePatch(patch) } catch (error) { throw new PluginError('PATCH_INVALID', 'The design patch is invalid.', [String(error)]) }
      if (patch.projectId !== project.id || patch.scenePath !== scenePath) throw new PluginError('PATCH_TARGET_MISMATCH', 'The patch does not match the selected project or scene.')
    }
    let prepared = await this.prepared(project)
    // Invariant: every render comes from a mirror at least as new as the
    // source it reports a fingerprint for. Otherwise the snapshot would carry
    // the current hash over stale pixels, and an exported package would
    // describe content the project does not contain — while still passing the
    // receiving agent's SHA-256 re-verification. The scene file is also
    // checked directly, since one created after the mirror is simply absent.
    const fingerprint = await readFingerprint(project, scenePath)
    prepared = await this.freshMirror(project, scenePath, fingerprint)
    const render = async () => {
      // Disposal removes the mirror this worker renders from, so launching it
      // afterwards fails deep inside `spawn` with an errno about a missing
      // directory. Say what actually happened instead.
      if (this.disposed) throw new PluginError('SERVICE_DISPOSED', 'The Godot preview service shut down while rendering. Reopen the design tab.')
      return prepared.worker.render({ scenePath, viewport, operations: patch?.operations ?? [], context: context ? workerContext(context) : undefined }, signal, this.timeoutMs)
    }
    let result
    try {
      result = await render()
    } catch (error) {
      if (this.disposed) throw new PluginError('SERVICE_DISPOSED', 'The Godot preview service shut down while rendering. Reopen the design tab.')
      const retryable = error instanceof PluginError && ['WORKER_CRASHED', 'WORKER_DISCONNECTED', 'WORKER_CONNECTION_FAILED', 'WORKER_STOPPED'].includes(error.code)
      if (!retryable || signal?.aborted) throw error
      prepared = await this.replaceWorker(project, prepared)
      result = await render()
    }
    const relevantSources = new Set(fingerprint.map((item) => item.path))
    const mirrorDiagnostics = prepared.diagnostics.filter((item) => !item.sourcePath || relevantSources.has(item.sourcePath))
    const runtimeOnly = runtimeBuiltDiagnostic(scenePath, result.nodes, mirrorDiagnostics)
    const appliedContext = result.contextApplied ? context?.selected : undefined
    return {
      imageDataUrl: `data:image/png;base64,${result.pngBase64}`,
      snapshot: {
        schemaVersion: 1,
        projectId: project.id,
        scenePath,
        viewport,
        fingerprint,
        nodes: result.nodes,
        diagnostics: [...(runtimeOnly ? [runtimeOnly] : []), ...mirrorDiagnostics, ...result.diagnostics],
        ...(appliedContext ? { previewContext: appliedContext } : {}),
        capturedAt: new Date().toISOString(),
      },
      draft: patch,
      targetAlphaCoverage: result.targetAlphaCoverage,
      contextApplied: result.contextApplied,
      ...(context?.selected ? { previewContext: context.selected } : {}),
    }
  }

  async open(project: DiscoveredProject, scenePath: string, viewport: ViewportSpec, signal?: AbortSignal, acceptSourceChanges = false, context?: PreviewContextCatalogV1): Promise<RenderedScene> {
    if (acceptSourceChanges) await this.prepare(project)
    const fingerprint = await readFingerprint(project, scenePath)
    const loaded = await loadDraft(project, scenePath)
    const saved = loaded.draft
    const draft = saved
      ? acceptSourceChanges
        ? await saveDraft(project, scenePath, { ...saved, viewport, baseFingerprint: fingerprint })
        : saved
      : createPatch({ projectId: project.id, scenePath, viewport, fingerprint })
    // The design resolution belongs to the draft: a preserved draft reopens at
    // the viewport it was designed at, not at the caller's default.
    const rendered = await this.render(project, scenePath, draft.viewport, draft, signal, context)
    const discarded: SceneDiagnostic[] = loaded.discarded ? [{
      severity: 'warning',
      code: 'DRAFT_DISCARDED',
      message: `A previous design draft for this scene could not be used and was set aside as ${loaded.discarded.movedTo}. Starting from the source scene. (${loaded.discarded.reason})`,
    }] : []
    return {
      ...rendered,
      snapshot: { ...rendered.snapshot, diagnostics: [...discarded, ...rendered.snapshot.diagnostics] },
      draft,
    }
  }

  /** Disposal is terminal: a later render would silently create a new temporary root and cleanup watcher to leak. */
  async dispose(): Promise<void> {
    this.disposed = true
    await this.creatingRoot?.catch(() => undefined)
    // Let anything mid-flight observe the flag and unwind before the temporary
    // root is removed, so cleanup runs last rather than racing a rebuild.
    await Promise.all([...this.preparing.values(), ...this.replacing.values(), ...this.freshening.values()]
      .map((pending) => pending.catch(() => undefined)))
    await Promise.all([...this.projects.values()].map((value) => value.worker.stop()))
    this.projects.clear()
    this.preparing.clear()
    this.replacing.clear()
    this.freshening.clear()

    const root = this.temporaryRoot
    if (root) {
      // `fs.promises.rm` retries forever on an entry it cannot unlink, and the
      // Cordis disposer awaits this — an unremovable file would hang plugin
      // unload indefinitely. Bound it and let the watcher finish the job.
      await Promise.race([
        rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 }).catch(() => undefined),
        new Promise((resolve) => setTimeout(resolve, 5_000)),
      ])
    }
    // The watcher is only cancelled once the tree is verifiably gone; leaving
    // it running is what makes a failed or raced removal recoverable. The root
    // is likewise only forgotten once it is gone, so a second disposal cannot
    // read "no root recorded" as "nothing left to clean up" and kill the only
    // thing that could still remove it.
    if (!root || !existsSync(root)) {
      cancelCleanupWatcher(this.cleanupWatcher)
      this.cleanupWatcher = undefined
      this.temporaryRoot = undefined
    }
  }

  /**
   * Synchronous fallback used only while the Node host is exiting. It runs
   * from `exit` and from a prepended signal listener, so it must not throw:
   * an exception there skips the listener's own removal and signal
   * re-delivery, stops later listeners — including the host's own shutdown
   * handler — and turns Ctrl-C into an uncaught exception.
   */
  disposeImmediately(): void {
    this.disposed = true
    // If the host keeps running after its signal hook, finish cleaning a root
    // that the filesystem had not returned when synchronous disposal ran.
    void this.creatingRoot?.then(() => this.dispose()).catch(() => undefined)
    for (const value of this.projects.values()) {
      try { value.worker.stopImmediately() } catch { /* keep tearing the rest down */ }
    }
    this.projects.clear()
    this.preparing.clear()
    this.replacing.clear()
    this.freshening.clear()

    if (this.temporaryRoot) {
      try {
        // Short retries only: this runs inside a signal handler that precedes
        // the host's own, so it must not block for seconds.
        rmSync(this.temporaryRoot, { recursive: true, force: true, maxRetries: 3, retryDelay: 10 })
      } catch { /* the watcher below is the fallback */ }
    }
    // The watcher is deliberately left running. A mirror build can still have
    // directory creations queued in the threadpool that land after this
    // removal succeeds, re-creating the root milliseconds later; cancelling on
    // a single successful `rmSync` turned a recoverable leak into a permanent
    // one. The watcher removes the tree when this process's IPC lease closes,
    // and exits harmlessly if there is nothing left to remove.
    this.cleanupWatcher = undefined
    this.temporaryRoot = undefined
  }
}
