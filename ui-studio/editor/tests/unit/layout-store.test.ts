import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'

import { copyLayout, createLayout, layoutHead, listLayouts, openLayout, saveLayout, sceneLayoutId } from '../../src/host/layout-store.js'
import { createPatch } from '../../src/shared/operations.js'
import type { DiscoveredProject } from '../../src/host/projects.js'

const temporary: string[] = []
afterEach(async () => Promise.all(temporary.splice(0).map(directory => rm(directory, { recursive: true, force: true }))))

async function project(): Promise<DiscoveredProject> {
  const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-layout-store-'))
  temporary.push(root)
  await writeFile(path.join(root, 'project.godot'), 'config/features=PackedStringArray("4.4")\n')
  return { id: '12345678-1234-1234-1234-123456789abc', root, name: 'Test', relativePath: '.', godotVersion: '4.4' }
}

describe('project layout store', () => {
  it('stores layouts in the repo and rejects a stale concurrent save', async () => {
    const target = await project()
    const patch = createPatch({ projectId: target.id, scenePath: 'UI/HUD.tscn', viewport: { width: 640, height: 360 }, fingerprint: [] })
    const created = await createLayout(target, { id: 'scene-hud-layout', name: 'HUD', payload: { kind: 'scene-patch', scenePath: patch.scenePath, patch } })
    expect(created.version.revision).toBe(1)

    const first = saveLayout(target, { id: created.document.id, name: 'HUD A', payload: created.document.payload, expectedRevision: created.version.revision, expectedEtag: created.version.etag })
    const second = saveLayout(target, { id: created.document.id, name: 'HUD B', payload: created.document.payload, expectedRevision: created.version.revision, expectedEtag: created.version.etag })
    const settled = await Promise.allSettled([first, second])
    expect(settled.filter(result => result.status === 'fulfilled')).toHaveLength(1)
    expect(settled.filter(result => result.status === 'rejected')[0]).toMatchObject({ reason: { code: 'LAYOUT_CONFLICT' } })
    expect((await listLayouts(target))[0]).toMatchObject({ id: 'scene-hud-layout', revision: 2 })
  })

  it('uses the file etag to detect external edits even when revision is unchanged', async () => {
    const target = await project()
    const patch = createPatch({ projectId: target.id, scenePath: 'HUD.tscn', viewport: { width: 640, height: 360 }, fingerprint: [] })
    const created = await createLayout(target, { id: 'scene-external-layout', name: 'HUD', payload: { kind: 'scene-patch', scenePath: patch.scenePath, patch } })
    const file = path.join(target.root, '.ui-studio', 'layouts', 'scene-external-layout.json')
    const external = JSON.parse(await readFile(file, 'utf8'))
    external.name = 'Changed outside'
    await writeFile(file, `${JSON.stringify(external, null, 2)}\n`)

    await expect(saveLayout(target, { id: created.document.id, payload: created.document.payload, expectedRevision: created.version.revision, expectedEtag: created.version.etag })).rejects.toMatchObject({ code: 'LAYOUT_CONFLICT' })
    expect((await layoutHead(target, created.document.id))?.etag).not.toBe(created.version.etag)
    expect((await openLayout(target, created.document.id))?.document.name).toBe('Changed outside')
  })

  it('reopens original and copied scene layouts independently after editing the copy', async () => {
    const target = await project()
    const patch = createPatch({ projectId: target.id, scenePath: 'HUD.tscn', viewport: { width: 640, height: 360 }, fingerprint: [] })
    const original = await createLayout(target, { id: sceneLayoutId(patch.scenePath), name: 'HUD', payload: { kind: 'scene-patch', scenePath: patch.scenePath, patch } })
    const copy = await copyLayout(target, original.document.id, 'HUD alternative')
    const editedPatch = { ...patch, sceneNotes: 'Independent copy edits' }
    await saveLayout(target, { id: copy.document.id, payload: { kind: 'scene-patch', scenePath: patch.scenePath, patch: editedPatch }, expectedRevision: copy.version.revision, expectedEtag: copy.version.etag })

    expect((await listLayouts(target)).map(item => item.id).sort()).toEqual([original.document.id, copy.document.id].sort())
    expect(await openLayout(target, original.document.id)).toMatchObject({ document: { name: 'HUD', payload: { patch: { sceneNotes: '' } } } })
    expect(await openLayout(target, copy.document.id)).toMatchObject({ document: { name: 'HUD alternative', payload: { patch: { sceneNotes: 'Independent copy edits' } } } })
  })
})
