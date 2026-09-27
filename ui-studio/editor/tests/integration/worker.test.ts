import { createHash } from 'node:crypto'
import { spawn, spawnSync } from 'node:child_process'
import { access, appendFile, chmod, cp, mkdir, mkdtemp, readFile, readdir, rm, stat, symlink, utimes, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterAll, describe, expect, it } from 'vitest'
import { PNG } from 'pngjs'

import { discoverGodot } from '../../src/host/godot-binary.js'
import { fingerprintsEqual, sceneFingerprint } from '../../src/host/fingerprint.js'
import { draftFile, loadDraft, saveDraft } from '../../src/host/drafts.js'
import { exportDesign } from '../../src/host/exporter.js'
import { createSafeMirror } from '../../src/host/mirror.js'
import { discoverProjects } from '../../src/host/projects.js'
import { RenderService } from '../../src/host/render-service.js'
import { GodotWorkerClient } from '../../src/host/worker-client.js'
import { createPatch } from '../../src/shared/operations.js'
import type { GodotLayoutPatchV1 } from '../../src/shared/types.js'

const fixtureRoot = path.resolve('fixtures/godot-project')
let service: RenderService | undefined
let draftHome: string
const originalDshHome = process.env.DSH_HOME

interface WorkerInternals {
  child?: { pid?: number; kill(signal?: NodeJS.Signals): void }
  macLaunch?: { pid?: number }
  socket?: { destroy(): void }
}

function processExists(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch {
    return false
  }
}

/** Godot processes whose --path points at a plugin mirror, orphans included. */
function godotProcessCount(marker: string): number {
  const result = spawnSync('/bin/ps', ['-axo', 'command='], { encoding: 'utf8' })
  if (typeof result.stdout !== 'string') return 0
  return result.stdout.split(/\r?\n/).filter((line) => line.includes(marker) && /[Gg]odot/.test(line)).length
}

function workerFor(renderService: RenderService, projectId: string): GodotWorkerClient | undefined {
  return (renderService as unknown as { projects: Map<string, { worker: GodotWorkerClient }> }).projects.get(projectId)?.worker
}

afterAll(async () => {
  await service?.dispose()
  if (originalDshHome === undefined) delete process.env.DSH_HOME; else process.env.DSH_HOME = originalDshHome
  if (draftHome) await rm(draftHome, { recursive: true, force: true })
})

async function hashSources(): Promise<Record<string, string>> {
  const paths = ['project.godot', 'main.tscn', 'inherited.tscn', 'parts/badge.tscn', 'sentinel.gd']
  return Object.fromEntries(await Promise.all(paths.map(async (relative) => [relative, createHash('sha256').update(await readFile(path.join(fixtureRoot, relative))).digest('hex')])))
}

function expectPixel(png: PNG, x: number, y: number, expected: [number, number, number, number], tolerance = 4): void {
  const offset = (y * png.width + x) * 4
  const actual = [...png.data.subarray(offset, offset + 4)]
  actual.forEach((value, index) => expect(Math.abs(value - expected[index])).toBeLessThanOrEqual(tolerance))
}

async function importGodotAssets(executable: string, projectRoot: string): Promise<void> {
  await new Promise<void>((resolve, reject) => {
    const child = spawn(executable, ['--headless', '--editor', '--path', projectRoot, '--import', '--quit'], {
      cwd: projectRoot,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    })
    let output = ''
    const timer = setTimeout(() => child.kill('SIGKILL'), 30_000)
    child.stdout.on('data', (chunk) => { output += chunk.toString() })
    child.stderr.on('data', (chunk) => { output += chunk.toString() })
    child.once('error', (error) => { clearTimeout(timer); reject(error) })
    child.once('exit', (code) => {
      clearTimeout(timer)
      if (code === 0) resolve()
      else reject(new Error(`Godot import failed (${code ?? 'unknown'}): ${output}`))
    })
  })
}

// These drive a real Godot binary. Skipping keeps `npm pack`/`npm publish`
// runnable on a machine or CI image without Godot 4 installed, matching how
// the real-project suite already behaves.
const godotAvailable = await discoverGodot().then(() => true, () => false)

describe.skipIf(!godotAvailable)('real Godot worker', () => {
  it('renders repeatedly, applies patches, and never executes project scripts', async () => {
    draftHome = await mkdtemp(path.join(os.tmpdir(), 'gdu-drafts-'))
    process.env.DSH_HOME = draftHome
    const sourceHashes = await hashSources()
    const project = (await discoverProjects(fixtureRoot))[0]
    expect(project).toBeDefined()
    service = new RenderService(await discoverGodot(), 30_000)
    const opened = await service.open(project, 'main.tscn', { width: 640, height: 360 })
    const lifecycleHoldMs = Number(process.env.GDU_FOCUS_HOLD_MS ?? 0)
    if (Number.isFinite(lifecycleHoldMs) && lifecycleHoldMs > 0) {
      // Manual macOS QA hook: keep the real worker alive long enough for
      // repeated foreground-application sampling without changing runtime.
      await new Promise((resolve) => setTimeout(resolve, lifecycleHoldMs))
    }
    expect(Buffer.from(opened.imageDataUrl.split(',')[1], 'base64').subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a')
    expect(opened.snapshot.nodes.some((node) => node.path === '/Main/Title')).toBe(true)
    expect(opened.snapshot.nodes.find((node) => node.path === '/Main/Cards/Primary')?.constraints.containerManaged).toBe(true)
    const baseline = PNG.sync.read(Buffer.from(opened.imageDataUrl.split(',')[1], 'base64'))
    expect(baseline).toMatchObject({ width: 640, height: 360 })
    expectPixel(baseline, 10, 10, [14, 19, 32, 255])
    expectPixel(baseline, 100, 120, [33, 97, 199, 255])
    expectPixel(baseline, 250, 120, [110, 56, 184, 255])
    expectPixel(baseline, 330, 292, [239, 147, 45, 255], 8)

    const patch: GodotLayoutPatchV1 = {
      ...opened.draft!,
      operations: [{
        id: 'move-title',
        kind: 'set_properties',
        nodePath: '/Main/Title',
        nodeType: 'Label',
        before: { position: { type: 'Vector2', x: 40, y: 28 } },
        after: { position: { type: 'Vector2', x: 72, y: 44 } },
      }],
    }
    const changed = await service.render(project, 'main.tscn', { width: 640, height: 360 }, patch)
    expect(changed.imageDataUrl).not.toBe(opened.imageDataUrl)
    expect(changed.snapshot.nodes.find((node) => node.path === '/Main/Title')?.properties.position).toEqual({ type: 'Vector2', x: 72, y: 44 })

    const worker = workerFor(service, project.id)
    const workerInternals = worker as unknown as WorkerInternals
    if (workerInternals.child) workerInternals.child.kill('SIGKILL')
    else if (workerInternals.macLaunch?.pid) process.kill(workerInternals.macLaunch.pid, 'SIGKILL')
    else throw new Error('The integration test could not identify the Godot worker process.')
    await new Promise((resolve) => setTimeout(resolve, 150))
    const recovered = await service.render(project, 'main.tscn', { width: 640, height: 360 }, patch)
    expect(recovered.snapshot.nodes).toHaveLength(changed.snapshot.nodes.length)

    const recoveredWorker = workerFor(service, project.id)
    const inherited = await service.open(project, 'inherited.tscn', { width: 640, height: 360 })
    expect(workerFor(service, project.id)).toBe(recoveredWorker)
    expect(inherited.snapshot.nodes.some((node) => node.path === '/Main/Badge/Label')).toBe(true)
    expect(inherited.snapshot.nodes.find((node) => node.path === '/Main/Title')?.type).toBe('Label')
    await expect(access(path.join(fixtureRoot, 'SENTINEL_EXECUTED'))).rejects.toMatchObject({ code: 'ENOENT' })
    expect(await readFile(path.join(fixtureRoot, 'project.godot'), 'utf8')).toContain('UI Studio Fixture')
    expect(await hashSources()).toEqual(sourceHashes)
  }, 60_000)

  it('renders cached imported textures over a transparent canvas without modifying the source', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-imported-texture-'))
    let textureService: RenderService | undefined
    try {
      const binary = await discoverGodot()
      await writeFile(path.join(isolated, 'project.godot'), `[application]\nconfig/name="Imported Texture Fixture"\nconfig/features=PackedStringArray("4.6")\n\n[display]\nwindow/size/viewport_width=64\nwindow/size/viewport_height=64\n\n[rendering]\nrenderer/rendering_method="gl_compatibility"\n`, 'utf8')
      await writeFile(path.join(isolated, 'icon.svg'), `<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><rect width="16" height="16" fill="#ff2244"/></svg>\n`, 'utf8')
      await writeFile(path.join(isolated, 'SkillRing.gd'), `extends Control\n@export var icon: Texture2D:\n\tset(value):\n\t\ticon = value\n\t\tif _icon != null:\n\t\t\t_icon.texture = value\n@onready var _icon: TextureRect = $Icon\nfunc _ready() -> void:\n\tFileAccess.open("res://SENTINEL_EXECUTED", FileAccess.WRITE)\n\t_icon.texture = icon\n`, 'utf8')
      await writeFile(path.join(isolated, 'SkillRing.tscn'), `[gd_scene load_steps=2 format=3]\n\n[ext_resource type="Script" path="res://SkillRing.gd" id="1_script"]\n\n[node name="SkillRing" type="Control"]\ncustom_minimum_size = Vector2(16, 16)\nscript = ExtResource("1_script")\n\n[node name="Icon" type="TextureRect" parent="."]\noffset_right = 16.0\noffset_bottom = 16.0\nexpand_mode = 1\n`, 'utf8')
      await writeFile(path.join(isolated, 'main.tscn'), `[gd_scene load_steps=3 format=3]\n\n[ext_resource type="Texture2D" path="res://icon.svg" id="1_icon"]\n[ext_resource type="PackedScene" path="res://SkillRing.tscn" id="2_ring"]\n\n[node name="Main" type="Control"]\nlayout_mode = 3\nanchors_preset = 15\nanchor_right = 1.0\nanchor_bottom = 1.0\ngrow_horizontal = 2\ngrow_vertical = 2\n\n[node name="Row" type="HBoxContainer" parent="."]\noffset_left = 8.0\noffset_top = 8.0\noffset_right = 48.0\noffset_bottom = 24.0\ntheme_override_constants/separation = 4\n\n[node name="SkillA" parent="Row" instance=ExtResource("2_ring")]\nlayout_mode = 2\nicon = ExtResource("1_icon")\n\n[node name="SkillB" parent="Row" instance=ExtResource("2_ring")]\nlayout_mode = 2\nicon = ExtResource("1_icon")\n`, 'utf8')
      await importGodotAssets(binary.path, isolated)
      const sidecarBefore = await readFile(path.join(isolated, 'icon.svg.import'))
      const sceneBefore = await readFile(path.join(isolated, 'main.tscn'))

      const project = (await discoverProjects(isolated))[0]
      textureService = new RenderService(binary, 30_000)
      const opened = await textureService.open(project, 'main.tscn', { width: 64, height: 64 })
      const png = PNG.sync.read(Buffer.from(opened.imageDataUrl.split(',')[1], 'base64'))
      expectPixel(png, 0, 0, [0, 0, 0, 0])
      expectPixel(png, 16, 16, [255, 34, 68, 255], 5)
      expectPixel(png, 36, 16, [255, 34, 68, 255], 5)
      const firstIcon = opened.snapshot.nodes.find((node) => node.path === '/Main/Row/SkillA/Icon')
      const secondIcon = opened.snapshot.nodes.find((node) => node.path === '/Main/Row/SkillB/Icon')
      expect(firstIcon?.bounds.x).toBeCloseTo(8, 3)
      expect(secondIcon?.bounds.x).toBeCloseTo(28, 3)
      expect(secondIcon!.bounds.x).toBeGreaterThan(firstIcon!.bounds.x)
      expect(opened.snapshot.diagnostics).toContainEqual(expect.objectContaining({ code: 'IMPORTED_ASSET_CACHE_COPIED' }))
      expect(opened.snapshot.diagnostics).toContainEqual(expect.objectContaining({ code: 'STATIC_SCRIPT_BINDING_APPLIED' }))
      await expect(access(path.join(isolated, 'SENTINEL_EXECUTED'))).rejects.toMatchObject({ code: 'ENOENT' })
      expect(await readFile(path.join(isolated, 'icon.svg.import'))).toEqual(sidecarBefore)
      expect(await readFile(path.join(isolated, 'main.tscn'))).toEqual(sceneBefore)
    } finally {
      await textureService?.dispose()
      await rm(isolated, { recursive: true, force: true })
    }
  }, 60_000)

  it('self-terminates when the authenticated host socket disappears', async () => {
    const cleanupRoot = await mkdtemp(path.join(os.tmpdir(), 'ui-studio-'))
    const mirrorRoot = path.join(cleanupRoot, 'lease-project')
    const project = (await discoverProjects(fixtureRoot))[0]
    const worker = new GodotWorkerClient(await discoverGodot(), mirrorRoot)
    let pid: number | undefined
    try {
      await createSafeMirror(project, mirrorRoot)
      await worker.render({ scenePath: 'main.tscn', viewport: { width: 64, height: 64 }, operations: [] })
      const internals = worker as unknown as WorkerInternals
      pid = internals.macLaunch?.pid ?? internals.child?.pid
      expect(pid).toBeTypeOf('number')
      expect(processExists(pid!)).toBe(true)

      // Model an abrupt stock-host exit: no JSON shutdown and no explicit
      // process signal reaches the detached macOS worker.
      internals.socket?.destroy()

      await expect.poll(() => processExists(pid!), { timeout: 8_000, interval: 100 }).toBe(false)
    } finally {
      worker.stopImmediately()
      await rm(cleanupRoot, { recursive: true, force: true })
    }
  }, 30_000)

  it('synchronously terminates workers and removes mirrors during host exit cleanup', async () => {
    const immediateService = new RenderService(await discoverGodot(), 30_000)
    const project = (await discoverProjects(fixtureRoot))[0]
    try {
      await immediateService.open(project, 'main.tscn', { width: 64, height: 64 })
      const worker = workerFor(immediateService, project.id) as unknown as WorkerInternals
      const pid = worker.macLaunch?.pid ?? worker.child?.pid
      const temporaryRoot = (immediateService as unknown as { temporaryRoot?: string }).temporaryRoot
      expect(pid).toBeTypeOf('number')
      expect(temporaryRoot).toBeTypeOf('string')
      expect(processExists(pid!)).toBe(true)

      immediateService.disposeImmediately()

      await expect.poll(() => processExists(pid!), { timeout: 8_000, interval: 100 }).toBe(false)
      await expect(access(temporaryRoot!)).rejects.toMatchObject({ code: 'ENOENT' })
    } finally {
      immediateService.disposeImmediately()
    }
  }, 30_000)

  it('cancels and times out a non-responsive worker, then terminates it', async () => {
    const binary = await discoverGodot()
    const workerPath = path.resolve('tests/fixtures/hanging-worker.gd')
    const cancelled = new GodotWorkerClient(binary, fixtureRoot, workerPath)
    const controller = new AbortController()
    const cancelledRequest = cancelled.render({ scenePath: 'main.tscn', viewport: { width: 64, height: 64 }, operations: [] }, controller.signal, 5_000)
    setTimeout(() => controller.abort(), 80)
    await expect(cancelledRequest).rejects.toMatchObject({ code: 'REQUEST_CANCELLED' })
    await cancelled.stop()

    const timedOut = new GodotWorkerClient(binary, fixtureRoot, workerPath)
    await expect(timedOut.render({ scenePath: 'main.tscn', viewport: { width: 64, height: 64 }, operations: [] }, undefined, 180)).rejects.toMatchObject({ code: 'WORKER_TIMEOUT' })
    await timedOut.stop()
  }, 30_000)

  it('serializes concurrent renders and keeps the worker alive across cancellation', async () => {
    const serializeService = new RenderService(await discoverGodot(), 30_000)
    const project = (await discoverProjects(fixtureRoot))[0]
    const viewport = { width: 64, height: 64 }
    try {
      const first = await serializeService.render(project, 'main.tscn', viewport, undefined)
      const worker = workerFor(serializeService, project.id)
      expect(worker).toBeDefined()

      // Concurrent requests must queue host-side instead of hitting the
      // single-request worker's WORKER_BUSY guard.
      const [a, b] = await Promise.all([
        serializeService.render(project, 'main.tscn', viewport, undefined),
        serializeService.render(project, 'main.tscn', viewport, undefined),
      ])
      expect(a.imageDataUrl.startsWith('data:image/png;base64,')).toBe(true)
      expect(b.imageDataUrl.startsWith('data:image/png;base64,')).toBe(true)
      expect(workerFor(serializeService, project.id)).toBe(worker)

      // Cancelling a queued/in-flight render releases the caller without
      // restarting Godot; the next render reuses the same worker.
      const controller = new AbortController()
      const cancelled = serializeService.render(project, 'main.tscn', viewport, undefined, controller.signal)
      controller.abort()
      await expect(cancelled).rejects.toMatchObject({ code: 'REQUEST_CANCELLED' })
      const after = await serializeService.render(project, 'main.tscn', viewport, undefined)
      expect(after.imageDataUrl).toBe(first.imageDataUrl)
      expect(workerFor(serializeService, project.id)).toBe(worker)
    } finally {
      await serializeService.dispose()
    }
  }, 60_000)

  it('applies text and modulate edits and reports them in the snapshot', async () => {
    const textService = new RenderService(await discoverGodot(), 30_000)
    const project = (await discoverProjects(fixtureRoot))[0]
    const viewport = { width: 640, height: 360 }
    try {
      const opened = await textService.open(project, 'main.tscn', viewport)
      const title = opened.snapshot.nodes.find((node) => node.path === '/Main/Title')
      expect(title?.properties.text).toBe('UI STUDIO FIXTURE')
      expect(title?.properties.modulate).toEqual({ type: 'Color', r: 1, g: 1, b: 1, a: 1 })

      const patch: GodotLayoutPatchV1 = {
        ...opened.draft!,
        operations: [{
          id: 'retitle',
          kind: 'set_properties',
          nodePath: '/Main/Title',
          nodeType: 'Label',
          before: { text: 'UI STUDIO FIXTURE', modulate: { type: 'Color', r: 1, g: 1, b: 1, a: 1 } },
          after: { text: 'HP 100/100', modulate: { type: 'Color', r: 1, g: 0.2, b: 0.2, a: 0.5 } },
        }],
      }
      const changed = await textService.render(project, 'main.tscn', viewport, patch)
      const changedTitle = changed.snapshot.nodes.find((node) => node.path === '/Main/Title')
      expect(changedTitle?.properties.text).toBe('HP 100/100')
      expect(changedTitle?.properties.modulate).toMatchObject({ type: 'Color', a: 0.5 })
      expect(changed.imageDataUrl).not.toBe(opened.imageDataUrl)
      expect(changed.snapshot.diagnostics.filter((item) => item.code === 'PROPERTY_REJECTED')).toEqual([])
    } finally {
      await textService.dispose()
    }
  }, 60_000)

  it('never reports a fresh fingerprint over stale mirror pixels after an external edit', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-stale-'))
    const isolatedProject = path.join(isolated, 'project')
    const previousDshHome = process.env.DSH_HOME
    let staleService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      process.env.DSH_HOME = path.join(isolated, 'dsh-home')
      const project = (await discoverProjects(isolatedProject))[0]
      staleService = new RenderService(await discoverGodot(), 30_000)
      const viewport = { width: 640, height: 360 }
      const opened = await staleService.open(project, 'main.tscn', viewport)
      expect(opened.snapshot.nodes.find((node) => node.path === '/Main/Title')?.properties.text).toBe('UI STUDIO FIXTURE')

      // Edit the scene outside the plugin, exactly as the Godot editor would.
      const scenePath = path.join(isolatedProject, 'main.tscn')
      const edited = (await readFile(scenePath, 'utf8')).replace('UI STUDIO FIXTURE', 'EDITED IN GODOT')
      await writeFile(scenePath, edited, 'utf8')

      // A plain reopen (no acceptSourceChanges) must show the new content, not
      // the mirror captured before the edit.
      const reopened = await staleService.open(project, 'main.tscn', viewport)
      expect(reopened.snapshot.nodes.find((node) => node.path === '/Main/Title')?.properties.text).toBe('EDITED IN GODOT')
      expect(reopened.imageDataUrl).not.toBe(opened.imageDataUrl)

      // The snapshot fingerprint and the rendered content now describe the same
      // source, so an export either matches the draft base or is refused.
      const currentFingerprint = await sceneFingerprint(project, 'main.tscn')
      expect(reopened.snapshot.fingerprint).toEqual(currentFingerprint)
      if (fingerprintsEqual(reopened.draft!.baseFingerprint, currentFingerprint)) {
        const exported = await exportDesign({ project, scenePath: 'main.tscn', patchValue: reopened.draft, renderService: staleService })
        expect(await readFile(exported.files.snapshot, 'utf8')).toContain('EDITED IN GODOT')
      } else {
        await expect(exportDesign({ project, scenePath: 'main.tscn', patchValue: reopened.draft, renderService: staleService }))
          .rejects.toMatchObject({ code: 'SOURCE_CHANGED' })
      }
    } finally {
      await staleService?.dispose()
      if (previousDshHome === undefined) delete process.env.DSH_HOME; else process.env.DSH_HOME = previousDshHome
      await rm(isolated, { recursive: true, force: true })
    }
  }, 60_000)

  it('detects a deleted dependency and a content change that preserved its mtime', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-content-'))
    const isolatedProject = path.join(isolated, 'project')
    let contentService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      const stylePath = path.join(isolatedProject, 'panel.tres')
      const scenePath = path.join(isolatedProject, 'styled.tscn')
      await writeFile(stylePath, '[gd_resource type="StyleBoxFlat" format=3]\n\n[resource]\nbg_color = Color(1, 0, 0, 1)\n', 'utf8')
      await writeFile(scenePath, '[gd_scene load_steps=2 format=3]\n\n[ext_resource type="StyleBox" path="res://panel.tres" id="1_style"]\n\n[node name="Root" type="Panel"]\noffset_right = 64.0\noffset_bottom = 64.0\ntheme_override_styles/panel = ExtResource("1_style")\n', 'utf8')

      const project = (await discoverProjects(isolatedProject))[0]
      contentService = new RenderService(await discoverGodot(), 30_000)
      const viewport = { width: 64, height: 64 }
      const first = await contentService.render(project, 'styled.tscn', viewport, undefined)
      expect(await sceneFingerprint(project, 'styled.tscn')).toEqual(first.snapshot.fingerprint)

      // A rewrite that preserves the original mtime — what tar, rsync -a,
      // cp -p and backup restores all do — must still be seen.
      const before = await stat(scenePath)
      const edited = (await readFile(scenePath, 'utf8')).replace('offset_right = 64.0', 'offset_right = 32.0')
      await writeFile(scenePath, edited, 'utf8')
      await utimes(scenePath, before.atime, before.mtime)
      // utimes rounds to the filesystem's timestamp resolution, so the rewrite
      // is indistinguishable by mtime — which is the whole point.
      expect(Math.abs((await stat(scenePath)).mtimeMs - before.mtimeMs)).toBeLessThan(1)

      const backdated = await contentService.render(project, 'styled.tscn', viewport, undefined)
      expect(backdated.snapshot.nodes[0].bounds.width).toBeCloseTo(32, 0)
      expect(backdated.snapshot.fingerprint).toEqual(await sceneFingerprint(project, 'styled.tscn'))

      // Deleting a dependency leaves every surviving file byte-identical, so
      // it is only visible as a shrunken dependency set.
      const styledBefore = backdated.imageDataUrl
      await rm(stylePath)
      const deleted = await contentService.render(project, 'styled.tscn', viewport, undefined)
      expect(deleted.snapshot.fingerprint.map((item) => item.path)).not.toContain('panel.tres')
      expect(deleted.imageDataUrl).not.toBe(styledBefore)
    } finally {
      await contentService?.dispose()
      await rm(isolated, { recursive: true, force: true })
    }
  }, 90_000)

  it('opens a scene whose saved draft is unusable, setting the draft aside', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-baddraft-'))
    const isolatedProject = path.join(isolated, 'project')
    const previousDshHome = process.env.DSH_HOME
    let draftService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      process.env.DSH_HOME = path.join(isolated, 'dsh-home')
      const project = (await discoverProjects(isolatedProject))[0]
      draftService = new RenderService(await discoverGodot(), 30_000)
      const viewport = { width: 64, height: 64 }

      // A draft is convenience state. Corrupt JSON, a schema from a future
      // version and a draft belonging elsewhere must each leave the scene
      // openable — it used to be permanently unopenable, with the in-app
      // remedies unreachable because they need a loaded scene.
      for (const contents of [
        '{oh no',
        JSON.stringify({ ...createPatch({ projectId: project.id, scenePath: 'main.tscn', viewport, fingerprint: [] }), schemaVersion: 99 }),
        JSON.stringify(createPatch({ projectId: 'someone-else', scenePath: 'main.tscn', viewport, fingerprint: [] })),
      ]) {
        const file = draftFile(project, 'main.tscn')
        await mkdir(path.dirname(file), { recursive: true })
        await writeFile(file, contents, 'utf8')

        const opened = await draftService.open(project, 'main.tscn', viewport)
        expect(opened.draft?.operations).toEqual([])
        expect(opened.snapshot.diagnostics).toContainEqual(expect.objectContaining({ code: 'DRAFT_DISCARDED' }))
        // Set aside, not deleted: a hand-editable design stays recoverable.
        const quarantined = (await readdir(path.dirname(file))).filter((name) => name.includes('.unreadable-'))
        expect(quarantined.length).toBeGreaterThan(0)
        await Promise.all(quarantined.map((name) => rm(path.join(path.dirname(file), name))))
      }

      // A healthy draft still loads.
      const good = await saveDraft(project, 'main.tscn', createPatch({ projectId: project.id, scenePath: 'main.tscn', viewport, fingerprint: await sceneFingerprint(project, 'main.tscn') }))
      expect((await loadDraft(project, 'main.tscn')).draft?.createdAt).toBe(good.createdAt)
    } finally {
      await draftService?.dispose()
      if (previousDshHome === undefined) delete process.env.DSH_HOME; else process.env.DSH_HOME = previousDshHome
      await rm(isolated, { recursive: true, force: true })
    }
  }, 90_000)

  it('reports a timeout for a worker that never becomes ready, and still disposes', async () => {
    // The failure path used to deadlock: the readiness loop tore down through
    // stop(), stop() waited for the in-flight start, and the in-flight start
    // was the readiness loop. WORKER_START_TIMEOUT could never be raised, the
    // tab kept a spinner with no error, and dispose() hung with it — which on
    // macOS is the only path any launch failure can take.
    const binary = await discoverGodot()
    const workerPath = path.resolve('tests/fixtures/never-ready-worker.gd')
    const stuck = new GodotWorkerClient(binary, fixtureRoot, workerPath)
    const started = Date.now()
    await expect(Promise.race([
      stuck.render({ scenePath: 'main.tscn', viewport: { width: 64, height: 64 }, operations: [] }, undefined, 60_000),
      new Promise((_, reject) => setTimeout(() => reject(new Error('render hung: the start failure never surfaced')), 40_000)),
    ])).rejects.toMatchObject({ code: 'WORKER_START_TIMEOUT' })
    expect(Date.now() - started).toBeLessThan(30_000)

    await expect(Promise.race([
      stuck.stop(),
      new Promise((_, reject) => setTimeout(() => reject(new Error('stop hung')), 15_000)),
    ])).resolves.toBeUndefined()
  }, 90_000)

  it('leaves nothing behind when disposal races a project\'s first prepare', async () => {
    const binary = await discoverGodot()
    const project = (await discoverProjects(fixtureRoot))[0]
    for (const delayMs of [0, 40, 120, 400]) {
      const raced = new RenderService(binary, 30_000)
      const renders = Array.from({ length: 4 }, () =>
        raced.render(project, 'main.tscn', { width: 64, height: 64 }, undefined).then(() => 'ok', (error) => String(error)))
      await new Promise((resolve) => setTimeout(resolve, delayMs))
      const internals = raced as unknown as { projects: Map<string, unknown>; temporaryRoot?: string }
      // Captured before disposal clears it, and used to scope the process and
      // directory checks to this service — other suites run their own workers.
      const ownRoot = internals.temporaryRoot
      await raced.dispose()
      const outcomes = await Promise.all(renders)

      // Whether a render squeezed through or was refused, disposal must leave
      // no worker and no mirror: the host removes its exit hooks before
      // awaiting this disposer, so anything still running is unstoppable.
      expect(internals.projects.size).toBe(0)
      expect(internals.temporaryRoot).toBeUndefined()
      expect(outcomes.every((value) => value === 'ok' || value.includes('SERVICE_DISPOSED') || value.includes('shut down'))).toBe(true)
      if (ownRoot) {
        await expect.poll(() => godotProcessCount(ownRoot), { timeout: 10_000, interval: 200 }).toBe(0)
        await expect(access(ownRoot)).rejects.toMatchObject({ code: 'ENOENT' })
      }
    }
  }, 180_000)

  it('actually reparents a node, and refuses a cyclic one', async () => {
    const reparentService = new RenderService(await discoverGodot(), 30_000)
    const project = (await discoverProjects(fixtureRoot))[0]
    const viewport = { width: 640, height: 360 }
    try {
      const opened = await reparentService.open(project, 'main.tscn', viewport)
      expect(opened.snapshot.nodes.some((node) => node.path === '/Main/Cards/Secondary')).toBe(true)

      const patch: GodotLayoutPatchV1 = {
        ...opened.draft!,
        operations: [{
          id: 'lift-out', kind: 'reparent', nodePath: '/Main/Cards/Secondary',
          fromParentPath: '/Main/Cards', toParentPath: '/Main', toIndex: 1, preserveGlobalTransform: true,
        }],
      }
      const moved = await reparentService.render(project, 'main.tscn', viewport, patch)
      // The engine must really move it: the node's path changes and its old
      // path disappears. Nothing in the suite checked this, which is how a
      // nonexistent Godot method left reparent a silent no-op.
      expect(moved.snapshot.nodes.some((node) => node.path === '/Main/Secondary')).toBe(true)
      expect(moved.snapshot.nodes.some((node) => node.path === '/Main/Cards/Secondary')).toBe(false)
      expect(moved.snapshot.nodes.find((node) => node.path === '/Main/Secondary')?.parentPath).toBe('/Main')
      // Leaving the Container also frees its geometry.
      expect(moved.snapshot.nodes.find((node) => node.path === '/Main/Secondary')?.constraints.containerManaged).toBe(false)
      expect(moved.snapshot.diagnostics.filter((item) => item.severity === 'error')).toEqual([])
      expect(moved.imageDataUrl).not.toBe(opened.imageDataUrl)

      // A cyclic target is still refused, and refusal is still reported.
      const cyclic = await reparentService.render(project, 'main.tscn', viewport, {
        ...opened.draft!,
        operations: [{
          id: 'cycle', kind: 'reparent', nodePath: '/Main/Cards',
          fromParentPath: '/Main', toParentPath: '/Main/Cards/Primary', toIndex: 0, preserveGlobalTransform: true,
        }],
      })
      expect(cyclic.snapshot.diagnostics).toContainEqual(expect.objectContaining({ code: 'REPARENT_REJECTED' }))
      expect(cyclic.snapshot.nodes.some((node) => node.path === '/Main/Cards')).toBe(true)
    } finally {
      await reparentService.dispose()
    }
  }, 90_000)

  it('does not contradict a refusal with a false "not applied" error', async () => {
    const refusalService = new RenderService(await discoverGodot(), 30_000)
    const project = (await discoverProjects(fixtureRoot))[0]
    const viewport = { width: 64, height: 64 }
    try {
      const opened = await refusalService.open(project, 'main.tscn', viewport)
      const base = opened.draft!
      // Each of these is deliberately refused. Verifying a refusal would tell
      // the receiving agent the preview disagrees with the design when in fact
      // both declined — and that error lands in the exported instructions.
      const refusals: GodotLayoutPatchV1['operations'][] = [
        [{ id: 'r1', kind: 'reparent', nodePath: '/Main/Cards', fromParentPath: '/Main', toParentPath: '/Main/Cards', toIndex: 0, preserveGlobalTransform: true }],
        [{ id: 'r2', kind: 'reparent', nodePath: '/Main/Cards', fromParentPath: '/Main', toParentPath: '/Main/Cards/Primary', toIndex: 0, preserveGlobalTransform: true }],
        [{ id: 'r3', kind: 'reparent', nodePath: '/Main', fromParentPath: '/Main', toParentPath: '/Main/Cards', toIndex: 0, preserveGlobalTransform: true }],
        [{ id: 'r4', kind: 'reparent', nodePath: '/Main/Title', fromParentPath: '/Main', toParentPath: '/Main/Gone', toIndex: 0, preserveGlobalTransform: true }],
        [{ id: 'r5', kind: 'delete', nodePath: '/Main', nodeType: 'Control' }],
        [{ id: 'r6', kind: 'duplicate', nodePath: '/Main', nodeType: 'Control', newName: 'MainCopy', parentPath: '/Main', toIndex: 0 }],
        [{ id: 'r7', kind: 'duplicate', nodePath: '/Main/Vanished', nodeType: 'Control', newName: 'VanishedCopy', parentPath: '/Main', toIndex: 0 }],
      ]
      for (const operations of refusals) {
        const result = await refusalService.render(project, 'main.tscn', viewport, { ...base, operations })
        expect(result.snapshot.diagnostics.filter((item) => item.code === 'OPERATION_NOT_APPLIED')).toEqual([])
      }
    } finally {
      await refusalService.dispose()
    }
  }, 120_000)

  it('refuses to export a design the preview could not reproduce', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-unreproducible-'))
    const isolatedProject = path.join(isolated, 'project')
    const previousDshHome = process.env.DSH_HOME
    let blockedService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      process.env.DSH_HOME = path.join(isolated, 'dsh-home')
      await writeFile(path.join(isolatedProject, 'twins.tscn'), '[gd_scene format=3]\n\n[node name="Root" type="Control"]\noffset_right = 128.0\noffset_bottom = 128.0\n\n[node name="Left" type="Control" parent="."]\noffset_right = 64.0\noffset_bottom = 64.0\n\n[node name="Label" type="ColorRect" parent="Left"]\noffset_right = 32.0\noffset_bottom = 32.0\ncolor = Color(1, 0, 0, 1)\n\n[node name="Right" type="Control" parent="."]\noffset_left = 64.0\noffset_right = 128.0\noffset_bottom = 64.0\n\n[node name="Label" type="ColorRect" parent="Right"]\noffset_right = 32.0\noffset_bottom = 32.0\ncolor = Color(0, 0, 1, 1)\n', 'utf8')

      const project = (await discoverProjects(isolatedProject))[0]
      blockedService = new RenderService(await discoverGodot(), 30_000)
      const viewport = { width: 128, height: 128 }
      const opened = await blockedService.open(project, 'twins.tscn', viewport)
      const colliding: GodotLayoutPatchV1 = {
        ...opened.draft!,
        operations: [{
          id: 'collide', kind: 'reparent', nodePath: '/Root/Left/Label',
          fromParentPath: '/Root/Left', toParentPath: '/Root/Right', toIndex: 1, preserveGlobalTransform: true,
        }],
      }
      // Godot renames the moved node, so the package would describe the
      // namesake that never moved. Shipping it would hand an agent a patch
      // that contradicts its own reference images.
      await expect(exportDesign({ project, scenePath: 'twins.tscn', patchValue: colliding, renderService: blockedService }))
        .rejects.toMatchObject({ code: 'DESIGN_NOT_REPRODUCIBLE' })
      // Refused before anything was written. (The fixture ships an unrelated
      // `.ui-studio/main`, so this checks only this scene's package.)
      await expect(access(path.join(isolatedProject, '.ui-studio', 'twins'))).rejects.toMatchObject({ code: 'ENOENT' })

      // A design the preview reproduces still exports.
      const clean = await exportDesign({ project, scenePath: 'twins.tscn', patchValue: opened.draft, renderService: blockedService })
      expect(await readFile(clean.files.instructions, 'utf8')).toContain('Design resolution: 128×128')
    } finally {
      await blockedService?.dispose()
      if (previousDshHome === undefined) delete process.env.DSH_HOME; else process.env.DSH_HOME = previousDshHome
      await rm(isolated, { recursive: true, force: true })
    }
  }, 120_000)

  it('distinguishes a name Godot sanitized from a name already taken', async () => {
    const sanitizeService = new RenderService(await discoverGodot(), 30_000)
    const project = (await discoverProjects(fixtureRoot))[0]
    const viewport = { width: 64, height: 64 }
    try {
      const opened = await sanitizeService.open(project, 'main.tscn', viewport)
      // Godot node names cannot contain `.`; rewriting one is not a clash with
      // an existing sibling, and saying so would be a false report.
      const result = await sanitizeService.render(project, 'main.tscn', viewport, {
        ...opened.draft!,
        operations: [{
          id: 'dot', kind: 'duplicate', nodePath: '/Main/Title', nodeType: 'Label',
          newName: 'Bad.Name', parentPath: '/Main', toIndex: 1,
        }],
      })
      expect(result.snapshot.diagnostics).toContainEqual(expect.objectContaining({ code: 'NAME_REWRITTEN' }))
      expect(result.snapshot.diagnostics.filter((item) => item.code === 'NAME_COLLISION')).toEqual([])
    } finally {
      await sanitizeService.dispose()
    }
  }, 90_000)

  it('reports a name collision instead of describing the wrong node', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-collide-'))
    const isolatedProject = path.join(isolated, 'project')
    let collideService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      // Two nodes called Label under different parents — the norm in real UI.
      await writeFile(path.join(isolatedProject, 'collide.tscn'), '[gd_scene format=3]\n\n[node name="Root" type="Control"]\noffset_right = 128.0\noffset_bottom = 128.0\n\n[node name="Left" type="Control" parent="."]\noffset_right = 64.0\noffset_bottom = 64.0\n\n[node name="Label" type="ColorRect" parent="Left"]\noffset_right = 32.0\noffset_bottom = 32.0\ncolor = Color(1, 0, 0, 1)\n\n[node name="Right" type="Control" parent="."]\noffset_left = 64.0\noffset_right = 128.0\noffset_bottom = 64.0\n\n[node name="Label" type="ColorRect" parent="Right"]\noffset_right = 32.0\noffset_bottom = 32.0\ncolor = Color(0, 0, 1, 1)\n', 'utf8')

      const project = (await discoverProjects(isolatedProject))[0]
      collideService = new RenderService(await discoverGodot(), 30_000)
      const viewport = { width: 128, height: 128 }
      const opened = await collideService.open(project, 'collide.tscn', viewport)
      const moved = await collideService.render(project, 'collide.tscn', viewport, {
        ...opened.draft!,
        operations: [{
          id: 'collide', kind: 'reparent', nodePath: '/Root/Left/Label',
          fromParentPath: '/Root/Left', toParentPath: '/Root/Right', toIndex: 1, preserveGlobalTransform: true,
        }],
      })
      // Godot renames the moved node; without this the design would silently
      // describe the node that was already there.
      expect(moved.snapshot.diagnostics).toContainEqual(expect.objectContaining({ code: 'NAME_COLLISION' }))
      expect(moved.snapshot.diagnostics.filter((item) => item.code === 'OPERATION_NOT_APPLIED')).toEqual([])
    } finally {
      await collideService?.dispose()
      await rm(isolated, { recursive: true, force: true })
    }
  }, 90_000)

  it('shares one mirror rebuild across concurrent renders', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-race-'))
    const isolatedProject = path.join(isolated, 'project')
    let raceService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      const project = (await discoverProjects(isolatedProject))[0]
      raceService = new RenderService(await discoverGodot(), 30_000)
      const viewport = { width: 64, height: 64 }
      await raceService.render(project, 'main.tscn', viewport, undefined)

      // One source change followed by the burst of previews a drag produces.
      // Without a shared in-flight rebuild these raced over one another's
      // scratch directories and could leave the mirror without project.godot.
      const scenePath = path.join(isolatedProject, 'main.tscn')
      await writeFile(scenePath, (await readFile(scenePath, 'utf8')).replace('UI STUDIO FIXTURE', 'RACE PROBE'), 'utf8')
      const results = await Promise.all(Array.from({ length: 6 }, () =>
        raceService!.render(project, 'main.tscn', viewport, undefined).then(() => 'ok', (error) => String(error))))
      expect(results.filter((value) => value !== 'ok')).toEqual([])

      // The service must still be usable, not wedged on a half-written mirror.
      const after = await raceService.render(project, 'main.tscn', viewport, undefined)
      expect(after.snapshot.nodes.find((node) => node.path === '/Main/Title')?.properties.text).toBe('RACE PROBE')
    } finally {
      await raceService?.dispose()
      await rm(isolated, { recursive: true, force: true })
    }
  }, 120_000)

  it('owns exactly one worker per project through a rebuild across several scenes', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-leak-'))
    const isolatedProject = path.join(isolated, 'project')
    const launched: GodotWorkerClient[] = []
    const originalStart = GodotWorkerClient.prototype.start
    let leakService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      const project = (await discoverProjects(isolatedProject))[0]
      leakService = new RenderService(await discoverGodot(), 30_000)
      const viewport = { width: 64, height: 64 }
      const scenes = ['main.tscn', 'inherited.tscn', 'parts/badge.tscn']

      // Record every client that actually launched a process, so a worker the
      // service no longer references — and therefore can never stop — is
      // detectable rather than merely leaking in the background.
      GodotWorkerClient.prototype.start = async function patched(this: GodotWorkerClient) {
        if (!launched.includes(this)) launched.push(this)
        return originalStart.call(this)
      }

      await leakService.render(project, 'main.tscn', viewport, undefined)
      // A rebuild stops the current worker, so the renders already in flight
      // across other scenes all fail at once and each wants a replacement.
      const scenePath = path.join(isolatedProject, 'main.tscn')
      await writeFile(scenePath, (await readFile(scenePath, 'utf8')).replace('UI STUDIO FIXTURE', 'LEAK PROBE'), 'utf8')
      const outcomes = await Promise.all(scenes.flatMap((scene) => [0, 1, 2].map(() =>
        leakService!.render(project, scene, viewport, undefined).then(() => 'ok', (error) => String(error)))))
      expect(outcomes.filter((value) => value !== 'ok')).toEqual([])

      const owned = workerFor(leakService, project.id)
      const unreachable = launched.filter((client) => client !== owned)
      const stillRunning = unreachable.filter((client) => {
        const internals = client as unknown as WorkerInternals
        const pid = internals.macLaunch?.pid ?? internals.child?.pid
        return pid !== undefined && processExists(pid)
      })
      expect(stillRunning).toEqual([])

      const ownedPid = (owned as unknown as WorkerInternals | undefined)
      const pid = ownedPid?.macLaunch?.pid ?? ownedPid?.child?.pid
      await leakService.dispose()
      leakService = undefined
      if (pid !== undefined) await expect.poll(() => processExists(pid), { timeout: 8_000, interval: 100 }).toBe(false)
    } finally {
      GodotWorkerClient.prototype.start = originalStart
      await leakService?.dispose()
      for (const client of launched) client.stopImmediately()
      await rm(isolated, { recursive: true, force: true })
    }
  }, 180_000)

  it('does not rebuild the mirror for a dependency the mirror never captured', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-symlink-'))
    const isolatedProject = path.join(isolated, 'project')
    let symlinkService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      // A symlinked resource is never followed into the mirror, so its content
      // must not be compared against it — that would restart Godot on every
      // preview keystroke.
      await writeFile(path.join(isolated, 'outside.tres'), '[gd_resource type="StyleBoxFlat" format=3]\n\n[resource]\nbg_color = Color(0, 1, 0, 1)\n', 'utf8')
      await symlink(path.join(isolated, 'outside.tres'), path.join(isolatedProject, 'linked.tres'))
      await writeFile(path.join(isolatedProject, 'linked.tscn'), '[gd_scene load_steps=2 format=3]\n\n[ext_resource type="StyleBox" path="res://linked.tres" id="1_s"]\n\n[node name="Root" type="Panel"]\noffset_right = 64.0\noffset_bottom = 64.0\ntheme_override_styles/panel = ExtResource("1_s")\n', 'utf8')
      // A dependency under a directory the mirror never scans, and one whose
      // bytes are not valid UTF-8: both are tracked by fingerprints but not
      // captured by the mirror, and neither may trigger a rebuild.
      await mkdir(path.join(isolatedProject, 'build'), { recursive: true })
      await writeFile(path.join(isolatedProject, 'build', 'generated.tres'), '[gd_resource type="StyleBoxFlat" format=3]\n\n[resource]\nbg_color = Color(0, 0, 1, 1)\n', 'utf8')
      await writeFile(path.join(isolatedProject, 'binary.tres'), Buffer.concat([
        Buffer.from('[gd_resource type="StyleBoxFlat" format=3]\n\n[resource]\n; '),
        Buffer.from([0xff, 0xfe, 0x00, 0x80]),
        Buffer.from('\nbg_color = Color(1, 1, 0, 1)\n'),
      ]))
      await writeFile(path.join(isolatedProject, 'linked.tscn'), '[gd_scene load_steps=4 format=3]\n\n[ext_resource type="StyleBox" path="res://linked.tres" id="1_s"]\n[ext_resource type="StyleBox" path="res://build/generated.tres" id="2_s"]\n[ext_resource type="StyleBox" path="res://binary.tres" id="3_s"]\n\n[node name="Root" type="Panel"]\noffset_right = 64.0\noffset_bottom = 64.0\ntheme_override_styles/panel = ExtResource("1_s")\n', 'utf8')

      const project = (await discoverProjects(isolatedProject))[0]
      symlinkService = new RenderService(await discoverGodot(), 30_000)
      const viewport = { width: 64, height: 64 }
      const fingerprint = await sceneFingerprint(project, 'linked.tscn')
      expect(fingerprint.map((item) => item.path)).toEqual(
        expect.arrayContaining(['linked.tres', 'build/generated.tres', 'binary.tres']))

      await symlinkService.render(project, 'linked.tscn', viewport, undefined)
      const worker = workerFor(symlinkService, project.id)
      for (let index = 0; index < 3; index += 1) await symlinkService.render(project, 'linked.tscn', viewport, undefined)
      expect(workerFor(symlinkService, project.id)).toBe(worker)
    } finally {
      await symlinkService?.dispose()
      await rm(isolated, { recursive: true, force: true })
    }
  }, 90_000)

  it('reports an unreadable source with an actionable code on both paths', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-unreadable-'))
    const isolatedProject = path.join(isolated, 'project')
    const scenePath = path.join(isolatedProject, 'main.tscn')
    let unreadableService: RenderService | undefined
    let openService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      const project = (await discoverProjects(isolatedProject))[0]
      const binary = await discoverGodot()

      // render() builds the mirror before reading anything else.
      unreadableService = new RenderService(binary, 30_000)
      await chmod(scenePath, 0o000)
      await expect(unreadableService.render(project, 'main.tscn', { width: 64, height: 64 }, undefined))
        .rejects.toMatchObject({ code: 'MIRROR_BUILD_FAILED' })
      await chmod(scenePath, 0o644)

      // open() fingerprints the source first, so an unreadable dependency
      // surfaces there instead. Either way the browser gets a plugin code and
      // a sentence a designer can act on, never a bare errno.
      openService = new RenderService(binary, 30_000)
      await openService.render(project, 'main.tscn', { width: 64, height: 64 }, undefined)
      await chmod(scenePath, 0o000)
      const failure = await openService.open(project, 'main.tscn', { width: 64, height: 64 }).catch((error) => error)
      expect(failure).toMatchObject({ code: 'SOURCE_UNREADABLE' })
      expect(String(failure.message)).toMatch(/could not be read/)
    } finally {
      await chmod(scenePath, 0o644).catch(() => undefined)
      await unreadableService?.dispose()
      await openService?.dispose()
      await rm(isolated, { recursive: true, force: true })
    }
  }, 90_000)

  it('lets a Node2D under a Container keep its own transform', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-node2d-'))
    const isolatedProject = path.join(isolated, 'project')
    let node2dService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      await writeFile(path.join(isolatedProject, 'mixed.tscn'), '[gd_scene format=3]\n\n[node name="Root" type="Control"]\noffset_right = 128.0\noffset_bottom = 128.0\n\n[node name="Box" type="VBoxContainer" parent="."]\noffset_right = 128.0\noffset_bottom = 128.0\n\n[node name="Marker" type="Polygon2D" parent="Box"]\nposition = Vector2(10, 10)\npolygon = PackedVector2Array(0, 0, 20, 0, 20, 20, 0, 20)\ncolor = Color(1, 0, 1, 1)\n', 'utf8')

      const project = (await discoverProjects(isolatedProject))[0]
      node2dService = new RenderService(await discoverGodot(), 30_000)
      const viewport = { width: 128, height: 128 }
      const opened = await node2dService.open(project, 'mixed.tscn', viewport)
      const marker = opened.snapshot.nodes.find((node) => node.path === '/Root/Box/Marker')!
      // A Container lays out Control children only, so a Node2D beneath one is
      // freely positioned and must not be reported as container-managed.
      expect(marker.kind).toBe('node2d')
      expect(marker.constraints.containerManaged).toBe(false)

      const patch: GodotLayoutPatchV1 = {
        ...opened.draft!,
        operations: [{
          id: 'move-marker', kind: 'set_properties', nodePath: '/Root/Box/Marker', nodeType: 'Polygon2D',
          before: { position: { type: 'Vector2', x: 10, y: 10 } },
          after: { position: { type: 'Vector2', x: 80, y: 80 } },
        }],
      }
      const moved = await node2dService.render(project, 'mixed.tscn', viewport, patch)
      expect(moved.snapshot.nodes.find((node) => node.path === '/Root/Box/Marker')?.properties.position)
        .toEqual({ type: 'Vector2', x: 80, y: 80 })
      expect(moved.snapshot.diagnostics.some((item) => item.code === 'CONTAINER_PROPERTY_IGNORED')).toBe(false)
      expect(moved.snapshot.diagnostics.some((item) => item.code === 'PROPERTY_REJECTED')).toBe(false)
    } finally {
      await node2dService?.dispose()
      await rm(isolated, { recursive: true, force: true })
    }
  }, 90_000)

  it('reports container-overridden properties and nodes pushed outside the viewport', async () => {
    const diagnosticService = new RenderService(await discoverGodot(), 30_000)
    const project = (await discoverProjects(fixtureRoot))[0]
    try {
      const opened = await diagnosticService.open(project, 'main.tscn', { width: 640, height: 360 })
      const patch: GodotLayoutPatchV1 = {
        ...opened.draft!,
        operations: [{
          id: 'push-container-child',
          kind: 'set_properties',
          nodePath: '/Main/Cards/Primary',
          nodeType: 'ColorRect',
          before: { position: { type: 'Vector2', x: 0, y: 0 } },
          after: { position: { type: 'Vector2', x: 0, y: 0 } },
        }],
      }
      const managed = await diagnosticService.render(project, 'main.tscn', { width: 640, height: 360 }, patch)
      expect(managed.snapshot.diagnostics).toContainEqual(expect.objectContaining({
        code: 'CONTAINER_PROPERTY_IGNORED',
        nodePath: '/Main/Cards/Primary',
      }))

      // The fixture lays out for a wide viewport; a narrow phone frame pushes
      // whole subtrees out of frame, which must be named rather than silent.
      const narrow = await diagnosticService.render(project, 'main.tscn', { width: 200, height: 360 }, undefined)
      const offscreen = narrow.snapshot.diagnostics.find((item) => item.code === 'NODE_OFFSCREEN')
      expect(offscreen?.message).toMatch(/outside the 200×360 design viewport/)
      const wide = await diagnosticService.render(project, 'main.tscn', { width: 640, height: 360 }, undefined)
      expect(wide.snapshot.diagnostics.some((item) => item.code === 'NODE_OFFSCREEN')).toBe(false)
    } finally {
      await diagnosticService.dispose()
    }
  }, 60_000)

  it('refreshes the stale mirror when a scene created after open is rendered', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-newscene-'))
    const isolatedProject = path.join(isolated, 'project')
    let newSceneService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      const project = (await discoverProjects(isolatedProject))[0]
      newSceneService = new RenderService(await discoverGodot(), 30_000)
      await newSceneService.render(project, 'main.tscn', { width: 64, height: 64 }, undefined)

      await writeFile(path.join(isolatedProject, 'panel.tscn'), '[gd_scene format=3]\n\n[node name="Panel" type="ColorRect"]\noffset_right = 32.0\noffset_bottom = 32.0\ncolor = Color(1, 0, 0, 1)\n', 'utf8')
      const result = await newSceneService.render(project, 'panel.tscn', { width: 64, height: 64 }, undefined)
      expect(result.snapshot.nodes.some((node) => node.path === '/Panel')).toBe(true)
    } finally {
      await newSceneService?.dispose()
      await rm(isolated, { recursive: true, force: true })
    }
  }, 60_000)

  it('rebases a preserved draft after an explicit source reload and exports successfully', async () => {
    const isolated = await mkdtemp(path.join(os.tmpdir(), 'gdu-rebase-'))
    const isolatedProject = path.join(isolated, 'project')
    const previousDshHome = process.env.DSH_HOME
    let rebaseService: RenderService | undefined
    try {
      await cp(fixtureRoot, isolatedProject, { recursive: true })
      process.env.DSH_HOME = path.join(isolated, 'dsh-home')
      const project = (await discoverProjects(isolatedProject))[0]
      rebaseService = new RenderService(await discoverGodot(), 30_000)
      const opened = await rebaseService.open(project, 'main.tscn', { width: 640, height: 360 })
      const patch: GodotLayoutPatchV1 = {
        ...opened.draft!,
        operations: [{
          id: 'move-before-source-change',
          kind: 'set_properties',
          nodePath: '/Main/Title',
          nodeType: 'Label',
          before: { position: { type: 'Vector2', x: 40, y: 28 } },
          after: { position: { type: 'Vector2', x: 91, y: 28 } },
        }],
      }
      await saveDraft(project, 'main.tscn', patch)
      await appendFile(path.join(isolatedProject, 'main.tscn'), '\n; source conflict integration probe\n')

      await expect(exportDesign({ project, scenePath: 'main.tscn', patchValue: patch, renderService: rebaseService })).rejects.toMatchObject({ code: 'SOURCE_CHANGED' })

      const reloaded = await rebaseService.open(project, 'main.tscn', { width: 640, height: 360 }, undefined, true)
      expect(reloaded.draft?.operations).toEqual(patch.operations)
      expect(reloaded.draft?.baseFingerprint).toEqual(reloaded.snapshot.fingerprint)
      expect((await loadDraft(project, 'main.tscn')).draft?.baseFingerprint).toEqual(reloaded.snapshot.fingerprint)
      const exported = await exportDesign({ project, scenePath: 'main.tscn', patchValue: reloaded.draft, renderService: rebaseService })
      expect(await readFile(exported.files.patch, 'utf8')).toContain('move-before-source-change')
    } finally {
      await rebaseService?.dispose()
      if (previousDshHome === undefined) delete process.env.DSH_HOME; else process.env.DSH_HOME = previousDshHome
      await rm(isolated, { recursive: true, force: true })
    }
  }, 60_000)
})
