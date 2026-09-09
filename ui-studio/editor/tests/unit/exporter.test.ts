import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'

import { exportDesign } from '../../src/host/exporter.js'
import { sceneFingerprint } from '../../src/host/fingerprint.js'
import { generateAgentInstructions } from '../../src/host/instructions.js'
import { discoverProjects } from '../../src/host/projects.js'
import type { RenderService } from '../../src/host/render-service.js'
import { createPatch } from '../../src/shared/operations.js'
import type { RenderedScene, SceneSnapshotV1 } from '../../src/shared/types.js'

const temporary: string[] = []
afterEach(async () => Promise.all(temporary.splice(0).map((value) => rm(value, { recursive: true, force: true }))))
const onePixel = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M/wHwAF/gL+XyL9WQAAAABJRU5ErkJggg=='

describe('fingerprints and atomic export', () => {
  it('writes the complete agent package and blocks changed sources', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-export-'))
    temporary.push(root)
    await writeFile(path.join(root, 'project.godot'), 'config_version=5\n[application]\nconfig/features=PackedStringArray("4.0")\n')
    await writeFile(path.join(root, 'main.tscn'), '[gd_scene format=3]\n[node name="Root" type="Control"]\n')
    const project = (await discoverProjects(root))[0]
    const fingerprint = await sceneFingerprint(project, 'main.tscn')
    const patch = createPatch({ projectId: project.id, scenePath: 'main.tscn', viewport: { width: 320, height: 180 }, fingerprint })
    const snapshot: SceneSnapshotV1 = { schemaVersion: 1, projectId: project.id, scenePath: 'main.tscn', viewport: patch.viewport, fingerprint, nodes: [], diagnostics: [], capturedAt: new Date().toISOString() }
    const rendered: RenderedScene = { snapshot, imageDataUrl: onePixel, draft: patch }
    const renderService = { render: async () => rendered } as unknown as RenderService
    const result = await exportDesign({ project, scenePath: 'main.tscn', patchValue: patch, renderService })
    expect(await readFile(result.files.patch, 'utf8')).toContain('GodotLayoutPatchV1'.replace('GodotLayoutPatchV1', 'schemaVersion'))
    expect(await readFile(result.files.instructions, 'utf8')).toMatch(/recompute SHA-256|Container|after\.png/)
    expect((await readFile(result.files.before)).subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a')
    expect(result.agentPrompt).toContain('.ui-studio/main/layout.patch.json')

    await writeFile(path.join(root, 'main.tscn'), '[gd_scene format=3]\n[node name="Changed" type="Control"]\n')
    await expect(exportDesign({ project, scenePath: 'main.tscn', patchValue: patch, renderService })).rejects.toMatchObject({ code: 'SOURCE_CHANGED' })
  })

  it('generates explicit semantic instructions', () => {
    const patch = createPatch({ projectId: 'p', scenePath: 'ui.tscn', viewport: { width: 100, height: 100 }, fingerprint: [{ path: 'ui.tscn', sha256: 'abc' }] })
    const snapshot: SceneSnapshotV1 = { schemaVersion: 1, projectId: 'p', scenePath: 'ui.tscn', viewport: patch.viewport, fingerprint: patch.baseFingerprint, nodes: [], diagnostics: [], capturedAt: new Date().toISOString() }
    expect(generateAgentInstructions(patch, snapshot).markdown).toMatch(/anchors and offsets|size flags|global transform|could not be applied/)
  })

  it('carries per-node intent, final geometry and unsupported nodes into the agent package', () => {
    const transform = { type: 'Transform2D', x: { type: 'Vector2', x: 1, y: 0 }, y: { type: 'Vector2', x: 0, y: 1 }, origin: { type: 'Vector2', x: 0, y: 0 } } as const
    const node = (path: string, type: string, kind: SceneSnapshotV1['nodes'][number]['kind'], bounds: { x: number; y: number; width: number; height: number }, containerManaged = false): SceneSnapshotV1['nodes'][number] => ({
      path, parentPath: '/HUD', name: path.split('/').pop()!, type, kind, childIndex: 0, children: [], visible: true,
      bounds, localTransform: transform, globalTransform: transform, properties: {},
      constraints: { containerManaged, inherited: false, editable: kind !== 'unsupported' },
    })
    const base = createPatch({ projectId: 'p', scenePath: 'ui.tscn', viewport: { width: 1280, height: 720 }, fingerprint: [{ path: 'ui.tscn', sha256: 'abc' }] })
    const patch = {
      ...base,
      sceneNotes: 'Tighten the HUD for a 16:9 handheld.',
      nodeNotes: { '/HUD/MiniMap': 'Pull into the safe area; it clipped on device.', '/HUD/Ignored': '   ' },
      operations: [{
        id: 'move-map', kind: 'set_properties' as const, nodePath: '/HUD/MiniMap', nodeType: 'Panel',
        before: { position: { type: 'Vector2' as const, x: 1020, y: 24 } },
        after: { position: { type: 'Vector2' as const, x: 980, y: 40 } },
      }],
    }
    const snapshot: SceneSnapshotV1 = {
      schemaVersion: 1, projectId: 'p', scenePath: 'ui.tscn', viewport: patch.viewport, fingerprint: patch.baseFingerprint,
      nodes: [
        node('/HUD/MiniMap', 'Panel', 'control', { x: 980, y: 40, width: 230, height: 230 }),
        node('/HUD/SlotA', 'Panel', 'control', { x: 460, y: 600, width: 76, height: 76 }, true),
        node('/HUD/Tiles', 'TileMapLayer', 'unsupported', { x: 0, y: 0, width: 0, height: 0 }),
      ],
      diagnostics: [], capturedAt: new Date().toISOString(),
    }

    const output = generateAgentInstructions(patch, snapshot).markdown
    expect(output).toContain('Tighten the HUD for a 16:9 handheld.')
    expect(output).toContain('`/HUD/MiniMap`: Pull into the safe area')
    expect(output).not.toContain('/HUD/Ignored')
    expect(output).toContain('980, 40 · 230 × 230')
    expect(output).toContain('Design resolution: 1280×720')
    expect(output).toContain('`/HUD/Tiles` (TileMapLayer)')
    // Only nodes the patch touched belong in the geometry table.
    expect(output).not.toContain('/HUD/SlotA')
  })

  it('accepts deleting a temporary duplicate that the source scene cannot declare', () => {
    const base = createPatch({ projectId: 'p', scenePath: 'ui.tscn', viewport: { width: 1280, height: 720 }, fingerprint: [{ path: 'ui.tscn', sha256: 'abc' }] })
    const patch = {
      ...base,
      operations: [
        { id: 'duplicate', kind: 'duplicate' as const, nodePath: '/HUD/Vitals', nodeType: 'Panel', newName: 'VitalsCopy', parentPath: '/HUD', toIndex: 1 },
        { id: 'move-copy', kind: 'set_properties' as const, nodePath: '/HUD/VitalsCopy', nodeType: 'Panel', before: { offset_left: 20 }, after: { offset_left: 80 } },
        { id: 'delete-copy', kind: 'delete' as const, nodePath: '/HUD/VitalsCopy', nodeType: 'Panel' },
      ],
    }
    const snapshot: SceneSnapshotV1 = {
      schemaVersion: 1, projectId: 'p', scenePath: 'ui.tscn', viewport: patch.viewport, fingerprint: patch.baseFingerprint,
      nodes: [], diagnostics: [], capturedAt: new Date().toISOString(),
    }
    const source = '[gd_scene format=3]\n\n[node name="HUD" type="Control"]\n\n[node name="Vitals" type="Panel" parent="."]\n'
    const generated = generateAgentInstructions(patch, snapshot, source)

    expect(generated.unresolved).toEqual([])
    expect(generated.markdown).toContain('Duplicate `/HUD/Vitals` as `VitalsCopy`')
    expect(generated.markdown).toContain('Delete `/HUD/VitalsCopy`')
  })
})
