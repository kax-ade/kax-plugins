import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import { PNG } from 'pngjs'

import { exportDesign } from '../../src/host/exporter.js'
import { discoverGodot } from '../../src/host/godot-binary.js'
import { assertContextFingerprint, contextCatalog } from '../../src/host/preview-context.js'
import { discoverProjects } from '../../src/host/projects.js'
import { RenderService } from '../../src/host/render-service.js'
import { createPatch } from '../../src/shared/operations.js'
import type { DiscoveredProject } from '../../src/host/projects.js'

let root: string
let project: DiscoveredProject
let service: RenderService
let originalDshHome: string | undefined

function image(color: [number, number, number, number]): Buffer {
  const output = new PNG({ width: 64, height: 64 })
  for (let index = 0; index < output.data.length; index += 4) {
    output.data[index] = color[0]
    output.data[index + 1] = color[1]
    output.data[index + 2] = color[2]
    output.data[index + 3] = color[3]
  }
  return PNG.sync.write(output)
}

describe('Godot read-only preview background', () => {
  beforeAll(async () => {
    root = await mkdtemp(path.join(os.tmpdir(), 'gdu-context-worker-'))
    originalDshHome = process.env.DSH_HOME
    process.env.DSH_HOME = path.join(root, '.dsh-home')
    await mkdir(path.join(root, 'Scenes', 'UI'), { recursive: true })
    await mkdir(path.join(root, 'Scripts'), { recursive: true })
    await mkdir(path.join(root, 'assets', 'bg'), { recursive: true })
    await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="Context Worker"\nconfig/features=PackedStringArray("4.4")\n[rendering]\nrenderer/rendering_method="gl_compatibility"\n')
    await writeFile(path.join(root, 'Scenes', 'UI', 'HUD.tscn'), `[gd_scene format=3]\n[node name="HUD" type="Control"]\nlayout_mode = 3\nanchors_preset = 15\nanchor_right = 1.0\nanchor_bottom = 1.0\n[node name="Badge" type="ColorRect" parent="."]\noffset_left = 4.0\noffset_top = 4.0\noffset_right = 20.0\noffset_bottom = 20.0\ncolor = Color(1, 0, 0, 1)\n`)
    await writeFile(path.join(root, 'Scripts', 'Arena.gd'), `extends Node\nconst HUD = preload("res://Scenes/UI/HUD.tscn")\nfunc _ready():\n\tFileAccess.open("res://SENTINEL_EXECUTED", FileAccess.WRITE)\n\t_apply_world_background("bg_arena")\n`)
    await writeFile(path.join(root, 'assets', 'MANIFEST.json'), JSON.stringify({ assets: { bg_arena: { path: 'res://assets/bg/bg_arena.png' } } }))
    await writeFile(path.join(root, 'assets', 'bg', 'bg_arena.png'), image([14, 90, 110, 255]))
    project = (await discoverProjects(root))[0]
    service = new RenderService(await discoverGodot(), 30_000)
  }, 60_000)

  afterAll(async () => {
    await service?.dispose()
    if (originalDshHome === undefined) delete process.env.DSH_HOME; else process.env.DSH_HOME = originalDshHome
    await rm(root, { recursive: true, force: true })
  })

  it('composites a verified asset behind sparse HUD pixels without adding context nodes', async () => {
    const catalog = await contextCatalog(project, 'Scenes/UI/HUD.tscn')
    expect(catalog.selected).toMatchObject({ sourcePath: 'assets/bg/bg_arena.png', confidence: 'high' })
    const rendered = await service.render(project, 'Scenes/UI/HUD.tscn', { width: 64, height: 64 }, undefined, undefined, catalog)
    expect(rendered.contextApplied).toBe(true)
    expect(rendered.targetAlphaCoverage).toBeLessThan(.2)
    expect(rendered.snapshot.previewContext?.sourcePath).toBe('assets/bg/bg_arena.png')
    expect(rendered.snapshot.nodes.map((node) => node.path)).toEqual(['/HUD', '/HUD/Badge'])
    expect(rendered.snapshot.nodes.some((node) => node.path.includes('DshPreviewContext'))).toBe(false)
    const png = PNG.sync.read(Buffer.from(rendered.imageDataUrl.split(',')[1], 'base64'))
    expect([...png.data.subarray((40 * 64 + 40) * 4, (40 * 64 + 40) * 4 + 4)]).toEqual([14, 90, 110, 255])
    await expect(stat(path.join(root, 'SENTINEL_EXECUTED'))).rejects.toMatchObject({ code: 'ENOENT' })
  }, 60_000)

  it('exports composite references but keeps the patch target-only and detects changed context', async () => {
    const catalog = await contextCatalog(project, 'Scenes/UI/HUD.tscn')
    const opened = await service.open(project, 'Scenes/UI/HUD.tscn', { width: 64, height: 64 }, undefined, false, catalog)
    const patch = createPatch({ projectId: project.id, scenePath: 'Scenes/UI/HUD.tscn', viewport: { width: 64, height: 64 }, fingerprint: opened.snapshot.fingerprint })
    try {
      const exported = await exportDesign({ project, scenePath: 'Scenes/UI/HUD.tscn', patchValue: patch, renderService: service, context: catalog })
      expect(await readFile(exported.files.instructions, 'utf8')).toContain('Read-only preview context')
      const serialized = JSON.parse(await readFile(exported.files.patch, 'utf8')) as { operations: unknown[] }
      expect(serialized.operations).toEqual([])
      const before = PNG.sync.read(await readFile(exported.files.before))
      expect([...before.data.subarray((40 * 64 + 40) * 4, (40 * 64 + 40) * 4 + 4)]).toEqual([14, 90, 110, 255])
    } finally {
      await rm(path.join(root, '.ui-studio'), { recursive: true, force: true })
    }
    await writeFile(path.join(root, 'assets', 'bg', 'bg_arena.png'), image([40, 50, 60, 255]))
    const changed = await contextCatalog(project, 'Scenes/UI/HUD.tscn', true)
    expect(() => assertContextFingerprint(changed, catalog.selected?.sha256)).toThrow(/changed/)
  }, 90_000)
})
