import { createHash } from 'node:crypto'
import { mkdtemp, readFile, readdir, rm, stat } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import { PNG } from 'pngjs'

import { loadDraft, saveDraft } from '../../src/host/drafts.js'
import { allVisualAssets } from '../../src/host/asset-catalog.js'
import { exportDesign } from '../../src/host/exporter.js'
import { sceneFingerprint } from '../../src/host/fingerprint.js'
import { discoverGodot } from '../../src/host/godot-binary.js'
import { discoverProjects, listScenes } from '../../src/host/projects.js'
import { contextCatalog } from '../../src/host/preview-context.js'
import { RenderService } from '../../src/host/render-service.js'
import { createScreenDesign, suggestDesignPages } from '../../src/host/screen-designs.js'
import type { DiscoveredProject } from '../../src/host/projects.js'
import { appendOperation, createPatch } from '../../src/shared/operations.js'
import { lintScreenDesign } from '../../src/shared/screen-design.js'
import type { GodotLayoutPatchV1, RenderedScene } from '../../src/shared/types.js'

/**
 * Drives the plugin against a real game project rather than a fixture: a
 * 60-scene Godot 4.6 game with autoloads, an editor plugin, imported art and
 * CJK fonts. Point `GDU_REAL_PROJECT` at any Godot 4 project to re-run it;
 * the suite skips when the project is absent. The project is treated as
 * strictly read-only, and the whole tree is hashed before and after to prove
 * nothing was written into it.
 */
const PROJECT_ROOT = process.env.GDU_REAL_PROJECT ?? ''
const available = Boolean(PROJECT_ROOT) && await stat(path.join(PROJECT_ROOT, 'project.godot')).then(() => true, () => false)
const workspace = path.dirname(PROJECT_ROOT)

let service: RenderService | undefined
let project: DiscoveredProject
let draftHome: string
let treeBefore: string
const originalDshHome = process.env.DSH_HOME

async function hashTree(root: string): Promise<string> {
  const digest = createHash('sha256')
  const skip = new Set(['.git', '.godot', 'node_modules', '.dsh', 'build'])
  async function walk(directory: string): Promise<void> {
    const entries = (await readdir(directory, { withFileTypes: true })).sort((a, b) => a.name.localeCompare(b.name))
    for (const entry of entries) {
      if (skip.has(entry.name)) continue
      const absolute = path.join(directory, entry.name)
      if (entry.isSymbolicLink()) continue
      if (entry.isDirectory()) { await walk(absolute); continue }
      if (!entry.isFile()) continue
      digest.update(path.relative(root, absolute))
      digest.update(await readFile(absolute))
    }
  }
  await walk(root)
  return digest.digest('hex')
}

function png(scene: RenderedScene): PNG {
  return PNG.sync.read(Buffer.from(scene.imageDataUrl.split(',')[1], 'base64'))
}

function opaquePixels(image: PNG): number {
  let count = 0
  for (let index = 3; index < image.data.length; index += 4) if (image.data[index] > 8) count += 1
  return count
}

describe.skipIf(!available)('real game project: daodun-godot-example', () => {
  beforeAll(async () => {
    draftHome = await mkdtemp(path.join(os.tmpdir(), 'gdu-real-home-'))
    process.env.DSH_HOME = draftHome
    treeBefore = await hashTree(PROJECT_ROOT)
    const discovered = await discoverProjects(workspace, 1)
    project = discovered.find((candidate) => candidate.root === PROJECT_ROOT)!
    service = new RenderService(await discoverGodot(), 45_000)
  }, 120_000)

  afterAll(async () => {
    await service?.dispose()
    if (originalDshHome === undefined) delete process.env.DSH_HOME; else process.env.DSH_HOME = originalDshHome
    if (draftHome) await rm(draftHome, { recursive: true, force: true })
  })

  it('discovers the project and its declared design resolution', () => {
    expect(project).toBeDefined()
    expect(project.name).toBe('我的刀盾')
    expect(project.godotVersion).toBe('4.6')
    expect(project.viewport).toEqual({ width: 1920, height: 1080 })
    expect(project.mainScene).toBe('Scenes/Main.tscn')
  })

  it('lists every text scene with the main scene first', async () => {
    const scenes = await listScenes(project)
    expect(scenes.length).toBeGreaterThanOrEqual(50)
    expect(scenes[0]).toMatchObject({ path: 'Scenes/Main.tscn', isMain: true })
    expect(scenes.some((scene) => scene.path === 'Scenes/UI/HUD.tscn')).toBe(true)
    expect(scenes.every((scene) => scene.path.endsWith('.tscn'))).toBe(true)
    expect(scenes.find((scene) => scene.path === 'Scenes/Main.tscn')).toMatchObject({ runtimeBuilt: true })
    expect(scenes.find((scene) => scene.path === 'Scenes/Arena.tscn')?.suggestedScenes).toContain('Scenes/UI/HUD.tscn')
  })

  it('understands the visual library and produces a complete deterministic Gameplay HUD', async () => {
    const started = performance.now()
    const assets = await allVisualAssets(project)
    const suggestions = await suggestDesignPages(project)
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    expect(assets.filter((asset) => asset.kind === 'image').length).toBeGreaterThanOrEqual(200)
    expect(suggestions.map((item) => item.kind)).toEqual(['gameplay-hud', 'chest-popup', 'main-menu'])
    expect(suggestions[0]).toMatchObject({ confidence: 'high', targetScene: 'Scenes/UI/HUD.tscn' })
    expect(suggestions[0].referenceChain).toContain('assets/bg/bg_arena.png')
    expect(design.elements.find((element) => element.id === 'context-background')).toMatchObject({ locked: true, contextOnly: true, assetPath: 'assets/bg/bg_arena.png' })
    expect(design.elements.filter((element) => element.id.startsWith('group-skill-'))).toHaveLength(5)
    expect(design.elements.filter((element) => element.id.startsWith('skill-slot-'))).toHaveLength(5)
    expect(design.elements.filter((element) => element.id.startsWith('skill-slot-')).every((element) => element.kind === 'image' && element.godotType === 'TextureRect' && /(?:skill_slot|skill_frame|skill_well|skill_orb)/i.test(element.assetPath ?? ''))).toBe(true)
    expect(design.elements.filter((element) => element.id.startsWith('skill-icon-') && element.assetPath)).toHaveLength(5)
    expect(lintScreenDesign(design, assets).errorCount).toBe(0)
    const mainMenu = await createScreenDesign(project, 'page-main-menu')
    expect(mainMenu.elements.filter((element) => element.kind === 'button')).toHaveLength(3)
    expect(mainMenu.elements.filter((element) => element.kind === 'button').every((element) => ['normal', 'hover', 'pressed', 'disabled'].every((state) => element.stateAssets?.[state as keyof NonNullable<typeof element.stateAssets>]))).toBe(true)
    expect(lintScreenDesign(mainMenu, assets).errorCount).toBe(0)
    // Includes a cold catalog walk; subsequent category/search calls use the
    // same immutable snapshot and are substantially faster.
    expect(performance.now() - started).toBeLessThan(2_000)
  }, 30_000)

  it('automatically composites the arena manifest background behind the editable HUD', async () => {
    const context = await contextCatalog(project, 'Scenes/UI/HUD.tscn')
    expect(context.selected).toMatchObject({ sourcePath: 'assets/bg/bg_arena.png', confidence: 'high', locked: true })
    const opened = await service!.open(project, 'Scenes/UI/HUD.tscn', project.viewport!, undefined, false, context)
    expect(opened.contextApplied).toBe(true)
    expect(opened.targetAlphaCoverage).toBeLessThan(.6)
    expect(opened.snapshot.previewContext?.sourcePath).toBe('assets/bg/bg_arena.png')
    expect(opened.snapshot.nodes.some((node) => node.path.includes('DshPreviewContext'))).toBe(false)
  }, 180_000)

  it('renders the HUD with real art and reports an editable tree', async () => {
    const opened = await service!.open(project, 'Scenes/UI/HUD.tscn', project.viewport!)
    const image = png(opened)
    expect(image).toMatchObject({ width: 1920, height: 1080 })
    // Real textures and fonts must reach the preview, not an empty canvas.
    expect(opaquePixels(image)).toBeGreaterThan(20_000)

    const nodes = opened.snapshot.nodes
    expect(nodes.length).toBeGreaterThan(30)
    expect(nodes[0].path).toBe('/HUD')
    expect(nodes.some((node) => node.kind === 'control' && node.constraints.editable)).toBe(true)
    // Labels expose their serialized text so a designer can restyle copy.
    expect(nodes.some((node) => typeof node.properties.text === 'string')).toBe(true)
    // Container children are surfaced as such rather than as free geometry.
    const managed = nodes.filter((node) => node.constraints.containerManaged)
    if (managed.length > 0) expect(managed[0].constraints.reason).toMatch(/Container/)

    const errors = opened.snapshot.diagnostics.filter((item) => item.severity === 'error')
    expect(errors).toEqual([])
  }, 180_000)

  it('never executes the project autoloads, scripts or editor plugin', async () => {
    const mirrorRoot = (service as unknown as { projects: Map<string, { mirrorRoot: string }> }).projects.get(project.id)!.mirrorRoot
    const hud = await readFile(path.join(mirrorRoot, 'Scenes', 'UI', 'HUD.tscn'), 'utf8')
    expect(hud).not.toMatch(/^script = /m)
    expect(hud).not.toContain('HUD.gd')
    expect(hud).not.toContain('[connection')
    // The sanitized project keeps display/render settings but no autoloads,
    // no editor plugins and no input map.
    const settings = await readFile(path.join(mirrorRoot, 'project.godot'), 'utf8')
    expect(settings).toContain('window/size/viewport_width=1920')
    expect(settings).not.toContain('autoload')
    expect(settings).not.toContain('editor_plugins')
    expect(settings).not.toContain('SignalsBus')
    await expect(stat(path.join(mirrorRoot, 'Scripts', 'UI', 'HUD.gd'))).rejects.toMatchObject({ code: 'ENOENT' })
    await expect(stat(path.join(mirrorRoot, 'addons', 'vfx_library', 'plugin.gd'))).rejects.toMatchObject({ code: 'ENOENT' })
  }, 60_000)

  it('applies a realistic design pass and reflects it in pixels and snapshot', async () => {
    const viewport = project.viewport!
    const opened = await service!.open(project, 'Scenes/UI/HUD.tscn', viewport)
    const target = opened.snapshot.nodes.find((node) =>
      node.kind === 'control' && node.constraints.editable && !node.constraints.containerManaged
      && node.bounds.width > 40 && node.bounds.height > 20 && node.visible && node.parentPath)
    expect(target, 'the HUD should expose at least one freely positioned control').toBeDefined()

    const position = target!.properties.position as { x: number; y: number }
    let patch = createPatch({ projectId: project.id, scenePath: 'Scenes/UI/HUD.tscn', viewport, fingerprint: opened.snapshot.fingerprint })
    patch = appendOperation(patch, {
      id: 'nudge', kind: 'set_properties', nodePath: target!.path, nodeType: target!.type,
      before: { position: { type: 'Vector2', x: position.x, y: position.y } },
      after: { position: { type: 'Vector2', x: position.x + 120, y: position.y + 64 } },
    })
    patch = appendOperation(patch, {
      id: 'tint', kind: 'set_properties', nodePath: target!.path, nodeType: target!.type,
      before: { modulate: { type: 'Color', r: 1, g: 1, b: 1, a: 1 } },
      after: { modulate: { type: 'Color', r: 1, g: 0.4, b: 0.3, a: 1 } },
    })

    const changed = await service!.render(project, 'Scenes/UI/HUD.tscn', viewport, patch)
    const moved = changed.snapshot.nodes.find((node) => node.path === target!.path)!
    expect(moved.properties.position).toEqual({ type: 'Vector2', x: position.x + 120, y: position.y + 64 })
    expect(moved.properties.modulate).toMatchObject({ type: 'Color', r: 1 })
    expect(changed.imageDataUrl).not.toBe(opened.imageDataUrl)
    expect(changed.snapshot.diagnostics.some((item) => item.code === 'PROPERTY_REJECTED')).toBe(false)
  }, 240_000)

  it('renders an instanced sub-scene and a gameplay scene with Node2D content', async () => {
    const ring = await service!.open(project, 'Scenes/UI/SkillRing.tscn', { width: 256, height: 256 })
    expect(png(ring)).toMatchObject({ width: 256, height: 256 })
    expect(ring.snapshot.nodes.length).toBeGreaterThan(0)

    const player = await service!.open(project, 'Scenes/Player/Player.tscn', { width: 512, height: 512 })
    expect(player.snapshot.nodes.some((node) => node.kind === 'node2d')).toBe(true)
    expect(player.snapshot.diagnostics.filter((item) => item.severity === 'error')).toEqual([])
  }, 240_000)

  it('reflows the HUD at a mobile resolution and names what left the frame', async () => {
    const viewport = project.viewport!
    const wide = await service!.render(project, 'Scenes/UI/HUD.tscn', viewport, undefined)
    const narrow = await service!.render(project, 'Scenes/UI/HUD.tscn', { width: 390, height: 844 }, undefined)
    expect(png(narrow)).toMatchObject({ width: 390, height: 844 })

    // This HUD is rooted in a CanvasLayer, which has no rect of its own; the
    // anchored Control beneath it is what must follow the design resolution.
    const anchored = (scene: RenderedScene) => scene.snapshot.nodes.find((node) =>
      node.kind === 'control' && node.properties.anchor_right === 1 && node.properties.anchor_bottom === 1)
    const wideRoot = anchored(wide)
    const narrowRoot = anchored(narrow)
    expect(wideRoot, 'the HUD should contain a full-rect Control').toBeDefined()
    expect(wideRoot!.bounds.width).toBeCloseTo(viewport.width, 0)
    expect(narrowRoot!.bounds.width).toBeCloseTo(390, 0)
    expect(narrowRoot!.bounds.height).toBeCloseTo(844, 0)

    // A layout built for 1920×1080 pushes content out of a phone frame; the
    // designer must be told rather than shown a mysteriously empty canvas.
    const offscreen = narrow.snapshot.diagnostics.find((item) => item.code === 'NODE_OFFSCREEN')
    expect(offscreen?.message).toMatch(/outside the 390×844 design viewport/)
    expect(wide.snapshot.diagnostics.some((item) => item.code === 'NODE_OFFSCREEN')).toBe(false)
  }, 180_000)

  it('says plainly when a scene builds its UI at run time', async () => {
    // Several scenes here serialize only a root node and create their UI in
    // _ready(). A blank preview must explain itself rather than look broken.
    const runtime = await service!.render(project, 'Scenes/UI/SkillTreePanel.tscn', { width: 1280, height: 720 }, undefined)
    expect(runtime.snapshot.nodes).toHaveLength(1)
    const notice = runtime.snapshot.diagnostics.find((item) => item.code === 'SCENE_BUILT_AT_RUNTIME')
    expect(notice?.message).toMatch(/no serialized layout to edit/)
    expect(notice?.sourcePath).toBe('Scenes/UI/SkillTreePanel.tscn')

    // A scene with real serialized geometry must not be flagged.
    const authored = await service!.render(project, 'Scenes/UI/HUD.tscn', project.viewport!, undefined)
    expect(authored.snapshot.diagnostics.some((item) => item.code === 'SCENE_BUILT_AT_RUNTIME')).toBe(false)
  }, 180_000)

  it('names the assets behind a missing import cache instead of only counting them', async () => {
    const opened = await service!.render(project, 'Scenes/UI/HUD.tscn', project.viewport!, undefined)
    const missing = opened.snapshot.diagnostics.find((item) => item.code === 'IMPORTED_ASSET_CACHE_MISSING')
    // This project has stale sidecars; if that ever stops being true the
    // diagnostic simply disappears, which is also correct.
    if (missing) expect(missing.message).toMatch(/render as placeholders: \S+\.\w+/)
  }, 180_000)

  it('fingerprints the scene plus every instanced dependency', async () => {
    const fingerprint = await sceneFingerprint(project, 'Scenes/UI/HUD.tscn')
    const paths = fingerprint.map((item) => item.path)
    expect(paths).toContain('project.godot')
    expect(paths).toContain('Scenes/UI/HUD.tscn')
    // HUD instances SkillRing.tscn, so a change there must invalidate a design.
    expect(paths).toContain('Scenes/UI/SkillRing.tscn')
    expect(fingerprint.every((item) => /^[0-9a-f]{64}$/.test(item.sha256))).toBe(true)
  })

  it('round-trips a draft and exports a reference package an agent can follow', async () => {
    const viewport = project.viewport!
    const opened = await service!.open(project, 'Scenes/UI/HUD.tscn', viewport)
    const target = opened.snapshot.nodes.find((node) =>
      node.kind === 'control' && node.constraints.editable && !node.constraints.containerManaged && node.parentPath)!
    const position = target.properties.position as { x: number; y: number }
    const patch: GodotLayoutPatchV1 = {
      ...createPatch({ projectId: project.id, scenePath: 'Scenes/UI/HUD.tscn', viewport, fingerprint: opened.snapshot.fingerprint }),
      sceneNotes: 'Tighten the vitals cluster for a 16:9 handheld pass.',
      nodeNotes: { [target.path]: 'Pull inside the safe area; it clipped on device.' },
      operations: [{
        id: 'safe-area', kind: 'set_properties', nodePath: target.path, nodeType: target.type,
        before: { position: { type: 'Vector2', x: position.x, y: position.y } },
        after: { position: { type: 'Vector2', x: position.x + 48, y: position.y + 24 } },
      }],
    }

    await saveDraft(project, 'Scenes/UI/HUD.tscn', patch)
    expect((await loadDraft(project, 'Scenes/UI/HUD.tscn')).draft?.operations).toHaveLength(1)
    const reopened = await service!.open(project, 'Scenes/UI/HUD.tscn', viewport)
    expect(reopened.draft?.operations).toHaveLength(1)

    const exportRoot = path.join(PROJECT_ROOT, '.ui-studio')
    try {
      const exported = await exportDesign({ project, scenePath: 'Scenes/UI/HUD.tscn', patchValue: reopened.draft, renderService: service! })
      const instructions = await readFile(exported.files.instructions, 'utf8')
      expect(instructions).toContain('Design resolution: 1920×1080')
      expect(instructions).toContain('Tighten the vitals cluster')
      expect(instructions).toContain('Pull inside the safe area')
      expect(instructions).toContain(target.path)
      // The target table must quote the serialized properties an agent writes
      // into the .tscn, not the runtime position/size it must never write —
      // moving a Control produces offsets, which are scalars.
      expect(instructions).toMatch(/`offset_left = -?[\d.]+`/)
      expect(instructions).toMatch(/`anchor_left = [\d.]+`/)
      expect(instructions).toMatch(/Write these serialized properties/)
      expect(instructions).not.toMatch(/`(position|size) = /)
      // The operation line still records what the designer did, and says why
      // that value is not the one to type.
      expect(instructions).toMatch(/change its position — runtime values/)
      expect(instructions).toContain('Scenes/UI/SkillRing.tscn')

      const snapshot = JSON.parse(await readFile(exported.files.snapshot, 'utf8')) as { nodes: Array<{ path: string; properties: Record<string, unknown> }> }
      const exportedTarget = snapshot.nodes.find((node) => node.path === target.path)!
      // The snapshot must carry serialized offsets, which are what an agent
      // actually writes into the .tscn.
      expect(typeof exportedTarget.properties.offset_left).toBe('number')

      const before = PNG.sync.read(await readFile(exported.files.before))
      const after = PNG.sync.read(await readFile(exported.files.after))
      expect(before.width).toBe(1920)
      expect(Buffer.compare(before.data, after.data)).not.toBe(0)
    } finally {
      // The export directory is the one thing the plugin writes into a project.
      await rm(exportRoot, { recursive: true, force: true })
    }
  }, 300_000)

  it('leaves the real project byte-identical', async () => {
    expect(await hashTree(PROJECT_ROOT)).toBe(treeBefore)
    await expect(stat(path.join(PROJECT_ROOT, '.ui-studio'))).rejects.toMatchObject({ code: 'ENOENT' })
  }, 120_000)
})
